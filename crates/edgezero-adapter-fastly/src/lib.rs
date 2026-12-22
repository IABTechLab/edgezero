//! Utilities for bridging Fastly Compute@Edge requests into the
//! `edgezero-core` service abstractions.

#![cfg_attr(
    feature = "fastly",
    expect(
        clippy::pub_use,
        reason = "reuse the platform serving limits and summary"
    )
)]

#[cfg(any(feature = "fastly", test))]
mod after_response;
// Compile storage helpers only for their runtime, CLI or colocated tests.
#[cfg(any(
    feature = "fastly",
    test,
    all(feature = "cli", not(target_arch = "wasm32"))
))]
pub(crate) mod chunked_config;
#[cfg(all(feature = "cli", not(target_arch = "wasm32")))]
pub mod cli;
#[cfg(feature = "fastly")]
pub mod config_store;
pub mod context;
pub mod delivery;
pub mod delivery_compression;
pub mod events;
#[cfg(feature = "fastly")]
pub mod key_value_store;
pub mod lifecycle;
#[cfg(any(feature = "fastly", all(test, not(target_arch = "wasm32"))))]
pub mod logger;
#[cfg(any(test, feature = "test-utils", feature = "fastly"))]
pub mod outbound;
#[cfg(feature = "fastly")]
pub mod request;
#[cfg(any(test, feature = "fastly"))]
pub mod response;
#[cfg(feature = "fastly")]
pub mod secret_store;

#[cfg(any(feature = "fastly", test))]
use edgezero_core::app::{App, Hooks};
#[cfg(any(feature = "fastly", test))]
use edgezero_core::error::EdgeError;
#[cfg(feature = "fastly")]
use edgezero_core::http::{Extensions, Response};
use edgezero_core::logging::ManagedLoggerError;
#[cfg(any(feature = "fastly", test))]
use edgezero_core::manifest::ResolvedLoggingConfig;
#[cfg(feature = "fastly")]
use edgezero_core::time::MonotonicClock;
#[cfg(feature = "fastly")]
pub use fastly::http::serve::{Serve, ServeSummary};
use std::num::NonZeroU32;
#[cfg(feature = "fastly")]
use std::sync::Once;

/// Fastly Compute's published per-execution heap and stack limits.
pub const FASTLY_PLATFORM: edgezero_core::PlatformMetadata = edgezero_core::PlatformMetadata::new(
    edgezero_core::PlatformFact::known(
        edgezero_core::MemoryCeiling::new(
            128_000_000,
            edgezero_core::MemoryCeilingScope::PerExecution,
            Some(1_000_000),
        ),
        edgezero_core::PlatformResourceSource::PlatformLimit {
            provider: "Fastly Compute",
        },
    ),
    edgezero_core::PlatformFact::known(
        edgezero_core::InboundRequestPopulationBound::new(NonZeroU32::MIN),
        edgezero_core::PlatformResourceSource::PlatformLimit {
            provider: "Fastly Compute",
        },
    ),
    edgezero_core::PlatformFact::unknown(edgezero_core::PlatformUnknownReason::ProviderUnpublished),
);

#[cfg(feature = "fastly")]
static FASTLY_ABI_INIT: Once = Once::new();

#[cfg(any(feature = "fastly", test))]
#[derive(Debug, Clone)]
pub struct FastlyLogging {
    pub echo_stdout: bool,
    pub endpoint: Option<String>,
    pub level: log::LevelFilter,
    pub use_fastly_logger: bool,
}

#[cfg(any(feature = "fastly", test))]
impl From<ResolvedLoggingConfig> for FastlyLogging {
    #[inline]
    fn from(config: ResolvedLoggingConfig) -> Self {
        let use_fastly_logger = config.endpoint.is_some();
        Self {
            echo_stdout: config.echo_stdout.unwrap_or(true),
            endpoint: config.endpoint,
            level: config.level.into(),
            use_fastly_logger,
        }
    }
}

#[cfg(any(feature = "fastly", test))]
fn build_target_app<A>() -> Result<App, EdgeError>
where
    A: Hooks,
{
    let app = App::build::<A>(FASTLY_PLATFORM)?;
    let metadata = A::stores().kv;
    if app
        .record_store_requirements()
        .keys()
        .any(|id| !metadata.is_some_and(|meta| meta.ids.contains(&id.as_str())))
    {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "record declaration uses an undeclared ID"
        )));
    }
    Ok(app)
}

/// Builds an app for an entrypoint that wires no KV store, where a declared record store
/// could never be served.
#[cfg(any(feature = "fastly", test))]
fn build_app_without_kv<A>() -> Result<App, EdgeError>
where
    A: Hooks,
{
    let app = build_target_app::<A>()?;
    if !app.record_store_requirements().is_empty() {
        return Err(EdgeError::internal(anyhow::anyhow!(
            "run_app_with_config does not wire KV; use run_app for record stores"
        )));
    }
    Ok(app)
}

#[cfg(feature = "fastly")]
fn init_fastly_abi() {
    FASTLY_ABI_INIT.call_once(fastly::init);
}

/// # Errors
/// Returns a fixed managed-logger error for invalid settings, a foreign backend,
/// or changed instance settings. Identical repeated initialization succeeds.
#[cfg(feature = "fastly")]
#[inline]
pub fn init_logger(
    endpoint: &str,
    level: log::LevelFilter,
    echo_stdout: bool,
) -> Result<(), ManagedLoggerError> {
    logger::init_logger(endpoint, level, echo_stdout)
}

/// # Errors
/// Returns `UnsupportedTarget` without changing logger state.
#[cfg(not(feature = "fastly"))]
#[inline]
pub fn init_logger(
    _endpoint: &str,
    _level: log::LevelFilter,
    _echo_stdout: bool,
) -> Result<(), ManagedLoggerError> {
    Err(ManagedLoggerError::UnsupportedTarget)
}

/// Entry point for a Fastly Compute application.
///
/// Portable store declarations and Fastly logging settings are baked into `A`
/// by the `app!` macro. Deployment binds physical stores to the baked logical
/// IDs through Fastly resource links.
///
/// # Errors
/// Returns logger setup, admission-abort or terminal-delivery errors. Assembly failures are
/// delivered as typed HTTP error responses rather than returned as host-generic errors.
#[cfg(feature = "fastly")]
#[inline]
pub fn run_app<A>() -> Result<(), fastly::Error>
where
    A: Hooks,
{
    run_app_with_hooks::<A, _, _, ()>(|_req, _extensions| {}, |_response| ()).map(|_state| ())
}

/// Runs the manifest-wired app through Fastly's closed request/response lifecycle.
///
/// `prepare` borrows the raw request and extension bag before conversion. `finalize` borrows only
/// routed responses before response-egress policy and framing. `EdgeZero` retains transmission
/// ownership; routed hook state is returned only after terminal delivery, while detached ingress
/// responses skip `finalize` and return `None`.
///
/// # Errors
/// Returns logger setup, admission-abort or terminal-delivery errors. Assembly failures are
/// delivered as detached HTTP responses and return `None` after successful delivery.
#[cfg(feature = "fastly")]
#[inline]
pub fn run_app_with_hooks<A, Prepare, Finalize, State>(
    prepare: Prepare,
    finalize: Finalize,
) -> Result<Option<State>, fastly::Error>
where
    A: Hooks,
    Prepare: FnOnce(&mut fastly::Request, &mut Extensions),
    Finalize: FnOnce(&mut Response) -> State,
{
    init_fastly_abi();
    let stores = A::stores();
    logger::initialize_for_app::<A>()?;
    let req = fastly::Request::from_client();
    let clock = MonotonicClock::default();
    let request_start = clock.now();
    let app = match build_target_app::<A>() {
        Ok(app) => app,
        Err(error) => {
            return request::send_assembly_error(req, error, request_start, clock)
                .into_standard_result()
                .map(|_state| None);
        }
    };
    request::send_request_with_registries_and_hooks(&app, stores, req, prepare, finalize)
        .into_standard_result()
}

/// Retain a successfully built app while the SDK serves sequential requests.
///
/// Each callback resolves fresh logical store registries. Logging uses baked
/// settings, and the adapter owns response delivery without SDK resends.
#[cfg(feature = "fastly")]
#[must_use = "inspect the summary or handle its terminal error with into_result()"]
#[inline]
pub fn serve_app<A>(serve: Serve) -> ServeSummary<fastly::Error>
where
    A: Hooks,
{
    serve_app_with_hooks::<A, _, _, _>(serve, |_request, _extensions| {}, |_response| ())
}

/// Retained serving with request-local preparation and routed response finalization.
///
/// The hooks follow [`run_app_with_hooks`]. Preparation runs before admission;
/// finalization runs only for routed responses, before adapter-owned delivery.
/// Captures persist across callbacks and must not accidentally retain request resources.
#[cfg(feature = "fastly")]
#[must_use = "inspect the summary or handle its terminal error with into_result()"]
#[inline]
pub fn serve_app_with_hooks<A, Prepare, Finalize, State>(
    serve: Serve,
    mut prepare: Prepare,
    mut finalize: Finalize,
) -> ServeSummary<fastly::Error>
where
    A: Hooks,
    Prepare: FnMut(&mut fastly::Request, &mut Extensions),
    Finalize: FnMut(&mut Response) -> State,
{
    init_fastly_abi();
    let stores = A::stores();
    lifecycle::serve_custom::<A, _, _, _>(
        serve,
        move |req, retained: &mut lifecycle::Sandbox<App>| {
            let clock = MonotonicClock::default();
            let request_start = clock.now();
            if let Err(error) = retained.initialize(build_target_app::<A>) {
                return request::send_assembly_error(req, error, request_start, clock)
                    .into_standard_result()
                    .map(|_state| ());
            }
            let app = retained.state().ok_or_else(|| {
                fastly::Error::msg("application initialization did not retain an app")
            })?;
            request::send_request_with_registries_and_hooks(
                app,
                stores,
                req,
                &mut prepare,
                &mut finalize,
            )
            .into_standard_result()
            .map(|_state| ())
        },
    )
}

/// Dispatch with an explicitly wired config store. Its name comes from the caller,
/// and its default key is `"default"`, not a manifest logical ID. KV is not
/// automatically injected; use [`request::FastlyService`] for explicit bindings.
/// An app that declares a record store fails assembly here; use [`run_app`].
///
/// # Errors
/// Returns logger setup, required-store, admission-abort or terminal-delivery errors.
/// Assembly failures are delivered as typed HTTP error responses.
#[cfg(feature = "fastly")]
#[inline]
pub fn run_app_with_config<A>(
    logging: &FastlyLogging,
    config_store_name: Option<&str>,
) -> Result<(), fastly::Error>
where
    A: Hooks,
{
    init_fastly_abi();
    logger::configure::<A>(logging)?;
    let req = fastly::Request::from_client();
    let clock = MonotonicClock::default();
    let request_start = clock.now();
    let app = match build_app_without_kv::<A>() {
        Ok(app) => app,
        Err(error) => {
            return request::send_assembly_error(req, error, request_start, clock)
                .into_standard_result()
                .map(|_state| ());
        }
    };
    let mut service = request::FastlyService::new(&app);
    if let Some(name) = config_store_name {
        service = service.with_config(name);
    }
    service
        .send_request_with_hooks(req, |_request, _extensions| {}, |_response| ())
        .into_standard_result()
        .map(|_state| ())
}

#[cfg(test)]
mod fastly_logging_tests {
    use super::*;
    use edgezero_core::manifest::LogLevel;

    #[test]
    fn fastly_logging_from_manifest_converts_defaults() {
        let config = ResolvedLoggingConfig {
            echo_stdout: Some(false),
            endpoint: Some("endpoint".to_owned()),
            level: LogLevel::Debug,
        };

        let logging: FastlyLogging = config.into();
        assert_eq!(logging.endpoint.as_deref(), Some("endpoint"));
        assert_eq!(logging.level, log::LevelFilter::Debug);
        assert!(!logging.echo_stdout);
        assert!(logging.use_fastly_logger);
    }

    #[test]
    fn fastly_logging_without_manifest_endpoint_does_not_install_named_logger() {
        let logging = FastlyLogging::from(ResolvedLoggingConfig::default());

        assert_eq!(logging.level, log::LevelFilter::Info);
        assert_eq!(logging.endpoint, None);
        assert!(!logging.use_fastly_logger);
        assert!(logging.echo_stdout);
    }
}

#[cfg(test)]
mod record_requirement_tests {
    use edgezero_core::app::{App, Hooks, StoreMetadata, StoresMetadata};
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
    fn record_layouts_must_name_declared_ids_without_opening_a_provider() {
        super::build_target_app::<Required<true>>().unwrap();
        let Err(error) = super::build_target_app::<Required<false>>() else {
            panic!("an undeclared record store ID must prevent assembly");
        };
        assert_eq!(error.status().as_u16(), 500);
        assert!(
            error
                .message()
                .contains("record declaration uses an undeclared ID")
        );
    }

    #[test]
    fn entrypoints_without_kv_reject_record_declarations_at_assembly() {
        let Err(error) = super::build_app_without_kv::<Required<true>>() else {
            panic!("an entrypoint without KV must not assemble a record app");
        };
        assert_eq!(error.status().as_u16(), 500);
        assert!(error.message().contains("use run_app for record stores"));
    }
}

#[cfg(test)]
mod platform_tests {
    use edgezero_core::app::{App, Hooks};
    use edgezero_core::error::EdgeError;
    use edgezero_core::router::RouterService;

    struct PlatformAwareConfiguration;

    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook exercises only target metadata propagation"
    )]
    impl Hooks for PlatformAwareConfiguration {
        fn configure(app: &mut App) -> Result<(), EdgeError> {
            if app.platform() == crate::FASTLY_PLATFORM {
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
    fn application_configuration_receives_fastly_platform_metadata() {
        let app = super::build_target_app::<PlatformAwareConfiguration>()
            .expect("configured application");

        assert_eq!(app.platform(), crate::FASTLY_PLATFORM);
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
        let Err(error) = super::build_target_app::<RouteFailure>() else {
            panic!("route failure must prevent target application assembly");
        };
        assert_eq!(error.status().as_u16(), 503);
        assert_eq!(error.message(), "route state unavailable");
    }
}
