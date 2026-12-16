//! Adapter helpers for Cloudflare Workers.
#![cfg_attr(
    all(feature = "cloudflare", target_arch = "wasm32"),
    expect(
        clippy::pub_use,
        reason = "re-export Cloudflare record store and Durable Object class at the crate root for generated Worker templates"
    )
)]

#[cfg(all(feature = "cli", not(target_arch = "wasm32")))]
pub mod cli;

#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
mod after_response;

// `config_store` compiles on host for its `InMemory` test backend; the
// production `Kv` backend is feature-gated internally.
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub mod config_store;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub mod context;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub mod key_value_store;
mod logger;
#[cfg(any(
    test,
    feature = "test-utils",
    all(feature = "cloudflare", target_arch = "wasm32")
))]
pub mod outbound;
pub mod record_store;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub mod request;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
pub mod response;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub mod secret_store;
#[cfg(test)]
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
mod test_runtime;

#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
use edgezero_core::OutboundScopeOwner;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use edgezero_core::app::{App, StoreMetadata};
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
use edgezero_core::app::{Hooks, StoresMetadata};
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use edgezero_core::context::RuntimeVariables;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
use edgezero_core::env_config::EnvConfig;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use edgezero_core::error::EdgeError;
use edgezero_core::logging::ManagedLoggerError;
#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
use edgezero_core::manifest::ResolvedEnvironmentBinding;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
use edgezero_core::manifest::{BakedManifest, DEFAULT_CLOUDFLARE_RECORD_BINDING};
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
use edgezero_core::time::MonotonicClock;
use log::LevelFilter;
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
pub use record_store::{CloudflareRecordStore, EdgeZeroRecordShard};
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
use worker::{Context, Env, Error as WorkerError, Request, Response};

/// Cloudflare Workers' published per-isolate memory limit.
pub const CLOUDFLARE_PLATFORM: edgezero_core::PlatformMetadata =
    edgezero_core::PlatformMetadata::new(
        edgezero_core::PlatformFact::known(
            edgezero_core::MemoryCeiling::new(
                128_000_000,
                edgezero_core::MemoryCeilingScope::PerInstance,
                None,
            ),
            edgezero_core::PlatformResourceSource::PlatformLimit {
                provider: "Cloudflare Workers",
            },
        ),
        edgezero_core::PlatformFact::unknown(
            edgezero_core::PlatformUnknownReason::ProviderUnpublished,
        ),
        edgezero_core::PlatformFact::unknown(
            edgezero_core::PlatformUnknownReason::ProviderUnpublished,
        ),
    );

#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
fn validate_record_stores(
    app: &App,
    metadata: Option<StoreMetadata>,
    provisioned: Option<&[String]>,
) -> Result<(), EdgeError> {
    let required = app.record_store_requirements();
    if required
        .keys()
        .any(|id| !metadata.is_some_and(|meta| meta.ids.contains(&id.as_str())))
    {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "record declaration uses an undeclared ID"
        )));
    }
    // Manifest validation already guarantees unique IDs. A manual Worker
    // without a baked manifest owns its bindings and has no list to compare.
    if let Some(ids) = provisioned
        && (required.len() != ids.len() || ids.iter().any(|id| !required.contains_key(id)))
    {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "[adapters.cloudflare.records].ids must match app.require_record_store declarations"
        )));
    }
    Ok(())
}

/// Install the Workers console backend with an immutable level and independent boot warnings.
///
/// # Errors
/// Returns `UnsupportedTarget` outside Workers, a foreign-logger conflict, or changed
/// configuration on a reused isolate.
#[inline]
pub fn init_logger(level: LevelFilter) -> Result<(), ManagedLoggerError> {
    logger::initialize(level)
}

/// Build an [`EnvConfig`] from a Cloudflare `Env`. Workers have no
/// `std::env`, and the `Env` binding object cannot be enumerated, so the exact
/// `EDGEZERO__STORES__<KIND>__<ID>__NAME` / `__KEY` keys are derived from the
/// baked store metadata and queried individually, alongside the fixed
/// `EDGEZERO__ADAPTER__*` / `EDGEZERO__LOGGING__*` keys.
///
/// `__KEY` is included for `CONFIG` ids only -- it's how spec 5.4 routes the
/// runtime extractor at a per-environment override blob (e.g. `app_config`
/// vs `app_config_staging`). KV/SECRETS bindings don't have a per-id key
/// override.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
fn env_config_from_worker(env: &Env, stores: StoresMetadata) -> EnvConfig {
    let mut keys: Vec<String> = vec![
        "EDGEZERO__ADAPTER__HOST".to_owned(),
        "EDGEZERO__ADAPTER__PORT".to_owned(),
        "EDGEZERO__LOGGING__LEVEL".to_owned(),
    ];
    for (kind, store_meta) in [
        ("CONFIG", stores.config),
        ("KV", stores.kv),
        ("SECRETS", stores.secrets),
    ] {
        if let Some(meta) = store_meta {
            for id in meta.ids {
                let id_upper = id.to_ascii_uppercase();
                keys.push(format!("EDGEZERO__STORES__{kind}__{id_upper}__NAME"));
                if kind == "CONFIG" {
                    keys.push(format!("EDGEZERO__STORES__{kind}__{id_upper}__KEY"));
                }
            }
        }
    }
    let vars = keys
        .into_iter()
        .filter_map(|key| env.var(&key).ok().map(|value| (key, value.to_string())));
    EnvConfig::from_vars(vars)
}

#[cfg(any(test, all(feature = "cloudflare", target_arch = "wasm32")))]
fn collect_worker_variables(
    bindings: &[ResolvedEnvironmentBinding],
    mut lookup: impl FnMut(&str) -> Option<String>,
) -> RuntimeVariables {
    RuntimeVariables::from_vars(bindings.iter().filter_map(|binding| {
        lookup(&binding.env)
            .or_else(|| binding.value.clone())
            .map(|value| (binding.name.clone(), value))
    }))
}

/// Entry point for a Cloudflare Workers application.
///
/// Portable store config is baked into `A` by the `app!` macro; adapter-specific
/// values (platform store names) are read at runtime from `EDGEZERO__*`
/// variables on the worker `Env`. No `edgezero.toml` is required.
///
/// # Errors
/// Returns a category-safe [`worker::Error`] for request conversion, admission abort or failed
/// delivery. Assembly failures use their typed HTTP status and the default error response.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[inline]
pub async fn run_app<A>(req: Request, env: Env, ctx: Context) -> Result<Response, WorkerError>
where
    A: Hooks,
{
    let callback = OutboundScopeOwner::callback();
    callback
        .run(async move {
            let env_config = env_config_from_worker(&env, A::stores());
            if !A::owns_logging() {
                init_logger(edgezero_core::resolve_logging_level(&env_config)).map_err(
                    |_error| {
                        WorkerError::RustError("managed logger initialization failed".to_owned())
                    },
                )?;
            }
            let clock = MonotonicClock::default();
            let request_start = clock.now();
            let app = match App::build::<A>(CLOUDFLARE_PLATFORM) {
                Ok(app) => app,
                Err(error) => {
                    drop(env);
                    return request::send_assembly_error(req, error, ctx, request_start, clock);
                }
            };
            dispatch_scoped_app::<A>(&app, req, env, ctx, env_config).await
        })
        .await
}

/// Dispatch a caller-owned app through canonical admission and response egress.
///
/// The app must be built from `A` with [`CLOUDFLARE_PLATFORM`]. This function does not
/// initialize logging or retain an app. Bindings and runtime variables are resolved
/// for every request; only application-owned, concurrency-safe state may be retained.
///
/// # Errors
/// Returns category-safe configuration, admission-abort, or adapter delivery errors.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[inline]
pub async fn dispatch_app<A>(
    app: &App,
    req: Request,
    env: Env,
    ctx: Context,
) -> Result<Response, WorkerError>
where
    A: Hooks,
{
    let env_config = env_config_from_worker(&env, A::stores());
    request::with_callback_scope(dispatch_scoped_app::<A>(app, req, env, ctx, env_config)).await
}

#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
async fn dispatch_scoped_app<A>(
    app: &App,
    req: Request,
    env: Env,
    ctx: Context,
    env_config: EnvConfig,
) -> Result<Response, WorkerError>
where
    A: Hooks,
{
    let stores = A::stores();
    let mut direct_ingress = false;
    let mut record_binding = DEFAULT_CLOUDFLARE_RECORD_BINDING.to_owned();
    let mut provisioned = None;
    let runtime_variables = match A::manifest() {
        BakedManifest::Absent => RuntimeVariables::default(),
        BakedManifest::Present(manifest) => {
            provisioned = Some(
                manifest
                    .cloudflare_records()
                    .map_or(&[][..], |records| records.ids.as_slice()),
            );
            direct_ingress = manifest.client_info_direct_ingress("cloudflare");
            manifest
                .cloudflare_record_binding()
                .clone_into(&mut record_binding);
            let resolved = manifest.environment_for("cloudflare");
            collect_worker_variables(&resolved.variables, |key| {
                env.var(key).ok().map(|value| value.to_string())
            })
        }
        BakedManifest::Malformed(_) | _ => {
            return Err(WorkerError::RustError(
                "application manifest is invalid".to_owned(),
            ));
        }
    };
    if let Err(error) = validate_record_stores(app, stores.kv, provisioned) {
        drop(env);
        return request::send_assembly_error(
            req,
            error,
            ctx,
            app.monotonic_now(),
            app.monotonic_clock(),
        );
    }
    if let Ok(override_binding) = env.var("EDGEZERO__ADAPTER__RECORD_BINDING") {
        let candidate = override_binding.to_string();
        if !candidate.is_empty() {
            record_binding = candidate;
        }
    }
    request::dispatch_with_registries(
        app,
        req,
        env,
        ctx,
        request::RegistryInputs {
            config_meta: stores.config,
            direct_ingress,
            kv_meta: stores.kv,
            record_binding: &record_binding,
            secret_meta: stores.secrets,
            env_config: &env_config,
            runtime_variables,
        },
    )
    .await
}

#[cfg(test)]
mod record_requirement_tests {
    use edgezero_core::app::{App, Hooks, StoreMetadata, StoresMetadata};
    use edgezero_core::http::StatusCode;
    use edgezero_core::key_value_store::KvError;
    use edgezero_core::router::RouterService;
    use edgezero_core::{EdgeError, RecordKeyLayout};

    struct Layout;
    impl RecordKeyLayout for Layout {
        fn id(&self) -> &'static str {
            "platform.record-test"
        }

        fn partition_prefix<'key>(&self, _key: &'key str) -> Result<&'key str, KvError> {
            Ok("group/")
        }

        fn validate(&self) -> Result<(), KvError> {
            Ok(())
        }

        fn validate_partition(&self, prefix: &str) -> Result<(), KvError> {
            if prefix == "group/" {
                Ok(())
            } else {
                Err(KvError::Validation("incomplete partition".to_owned()))
            }
        }

        fn version(&self) -> u32 {
            1
        }
    }

    struct Required<const DECLARED: bool>;
    #[expect(
        clippy::missing_trait_methods,
        reason = "record startup fixture retains unrelated Hooks defaults"
    )]
    impl<const DECLARED: bool> Hooks for Required<DECLARED> {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            app.require_record_store("identity", Layout)?;
            Ok(())
        }
        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
        fn stores() -> StoresMetadata {
            StoresMetadata {
                kv: DECLARED.then_some(StoreMetadata {
                    ids: &["identity"],
                    default: "identity",
                }),
                ..StoresMetadata::default()
            }
        }
    }

    #[test]
    fn record_requirement_admits_declared_store_and_rejects_undeclared_id() {
        let app = App::build::<Required<true>>(crate::CLOUDFLARE_PLATFORM).unwrap();
        let metadata = Required::<true>::stores().kv;
        super::validate_record_stores(&app, metadata, None).unwrap();
        let undeclared = super::validate_record_stores(&app, Required::<false>::stores().kv, None)
            .expect_err("undeclared record ID");
        assert_eq!(undeclared.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            undeclared
                .message()
                .contains("record declaration uses an undeclared ID")
        );
    }

    #[test]
    fn baked_records_must_match_hooks_in_both_directions() {
        let app = App::build::<Required<true>>(crate::CLOUDFLARE_PLATFORM).unwrap();
        let metadata = Some(StoreMetadata {
            ids: &["identity", "cache"],
            default: "cache",
        });
        let check = |ids: &[String]| super::validate_record_stores(&app, metadata, Some(ids));
        check(&["identity".to_owned()]).unwrap();
        assert!(check(&[]).is_err());
        assert!(check(&["cache".to_owned()]).is_err());
        assert!(check(&["identity".to_owned(), "cache".to_owned()]).is_err());
    }
}

#[cfg(test)]
mod platform_tests {
    use edgezero_core::app::{App, Hooks};
    use edgezero_core::error::EdgeError;
    use edgezero_core::manifest::ResolvedEnvironmentBinding;
    use edgezero_core::router::RouterService;

    struct PlatformAwareConfiguration;

    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook exercises only target metadata propagation"
    )]
    impl Hooks for PlatformAwareConfiguration {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            if app.platform() == crate::CLOUDFLARE_PLATFORM {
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
    fn application_configuration_receives_cloudflare_platform_metadata() {
        let app = App::build::<PlatformAwareConfiguration>(crate::CLOUDFLARE_PLATFORM)
            .expect("configured application");

        assert_eq!(app.platform(), crate::CLOUDFLARE_PLATFORM);
    }

    #[test]
    fn application_route_failure_preserves_target_error() {
        struct RouteFailure;
        #[expect(
            clippy::missing_trait_methods,
            reason = "tests typed route failure at target assembly"
        )]
        impl Hooks for RouteFailure {
            fn configure(_app: &mut App) -> Result<(), EdgeError> {
                Err(EdgeError::bad_request("configuration must not run"))
            }
            fn routes() -> Result<RouterService, EdgeError> {
                Err(EdgeError::service_unavailable("route state unavailable"))
            }
        }
        let Err(error) = App::build::<RouteFailure>(crate::CLOUDFLARE_PLATFORM) else {
            panic!("route failure must prevent target application assembly");
        };
        assert_eq!(error.status().as_u16(), 503);
        assert_eq!(error.message(), "route state unavailable");
    }

    #[test]
    fn declared_worker_variables_prefer_binding_then_manifest_default() {
        let bindings = [
            ResolvedEnvironmentBinding {
                description: None,
                env: "UPSTREAM_ORIGIN".to_owned(),
                name: "API_BASE_URL".to_owned(),
                value: Some("https://default.example".to_owned()),
            },
            ResolvedEnvironmentBinding {
                description: None,
                env: "OPTIONAL_BINDING".to_owned(),
                name: "OPTIONAL".to_owned(),
                value: None,
            },
        ];
        let runtime = super::collect_worker_variables(&bindings, |key| {
            (key == "UPSTREAM_ORIGIN").then(|| "https://worker.example".to_owned())
        });
        assert_eq!(runtime.get("API_BASE_URL"), Some("https://worker.example"));
        assert_eq!(runtime.get("OPTIONAL"), None);

        let defaulted = super::collect_worker_variables(&bindings, |_| None);
        assert_eq!(
            defaulted.get("API_BASE_URL"),
            Some("https://default.example")
        );
    }
}
