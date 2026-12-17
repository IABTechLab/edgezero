#![cfg_attr(
    any(test, feature = "test-utils"),
    expect(
        clippy::self_named_module_files,
        reason = "retain the existing request module file while separating the gated test bridge"
    )
)]

#[cfg(any(test, feature = "test-utils"))]
pub(crate) mod test_support;

use crate::SpinResponse;
use crate::after_response::unsupported_handle;
use crate::config_store::SpinConfigStore;
use crate::context::{SpinRequestContext, context_from_headers, direct_ingress_client_info};
use crate::geo::{SpinClientSource, ingress::capture_inputs};
use crate::ingress::capture_request_ingress;
use crate::key_value_store::{DEFAULT_MAX_LIST_KEYS, SpinKvStore};
use crate::response::from_egress_response;
use crate::secret_store::SpinSecretStore;
use edgezero_core::app::{App, FrameworkErrorDetail, StoreMetadata};
use edgezero_core::body::Body;
use edgezero_core::client_info::ClientInfo;
use edgezero_core::config_store::ConfigStoreHandle;
use edgezero_core::env_config::EnvConfig;
use edgezero_core::error::EdgeError;
use edgezero_core::geo::GeoOutcome;
#[cfg(test)]
use edgezero_core::http::request_builder;
use edgezero_core::http::{HeaderMap, Method, Request, RequestParts};
use edgezero_core::ingress::{
    IngressBeginOutcome, IngressDispatchOutcome, IngressFraming, IngressHeadAccounting,
    IngressHeadParts, PreparedIngress,
};
use edgezero_core::key_value_store::{KvError, KvHandle};
use edgezero_core::outbound::HttpClient;
use edgezero_core::response_egress::ResponseEgressEnvelope;
use edgezero_core::secret_store::{SecretHandle, SecretStore};
use edgezero_core::store_registry::{
    BoundSecretStore, ConfigRegistry, ConfigStoreBinding, KvRegistry, SecretRegistry, StoreRegistry,
};
use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
#[cfg(test)]
use futures::executor::block_on;
use futures_util::future::{Either, select};
use futures_util::stream::unfold;
use futures_util::{StreamExt as _, TryStreamExt as _};
use spin_sdk::http::Request as SpinRequest;
use spin_sdk::http::body::IncomingBodyExt as _;
use spin_sdk::time::sleep;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::outbound::{SpinOutboundClient, native_time};

/// Per-dispatch store wiring assembled before the request enters the router.
/// The struct itself is `pub(crate)` because `dispatch_with_handles` takes it
/// by value, but fields are constructed only inside this module so they stay
/// private and the field-scoped-visibility lint does not fire.
#[derive(Default)]
pub(crate) struct Stores {
    client_source: SpinClientSource,
    config_registry: Option<ConfigRegistry>,
    config_store: Option<ConfigStoreHandle>,
    kv: Option<KvHandle>,
    kv_registry: Option<KvRegistry>,
    secret_registry: Option<SecretRegistry>,
    secrets: Option<SecretHandle>,
}

fn detached_error_envelope(
    app: &App,
    error: EdgeError,
    request_method: Method,
    request_start: MonotonicInstant,
) -> anyhow::Result<ResponseEgressEnvelope> {
    match app.detached_ingress_error_egress(error, request_method, request_start) {
        IngressDispatchOutcome::Response(envelope) => Ok(*envelope),
        IngressDispatchOutcome::Aborted | _ => Err(anyhow::anyhow!("ingress admission aborted")),
    }
}

/// Convert a Spin `Request` into an `EdgeZero` core `Request`.
///
/// Preserves the body as a lazy stream without a read deadline, inserts
/// `SpinRequestContext`, and adds an outbound [`HttpClient`] to extensions.
/// The body is not read here; read failures surface when it is consumed.
///
/// # Errors
/// Never returns an error; the `Result` is kept for the established signature.
#[inline]
#[expect(
    clippy::unused_async,
    reason = "the public converter retains its established async API while request bodies remain lazy"
)]
pub async fn into_core_request(req: SpinRequest) -> Result<Request, EdgeError> {
    let (parts, body) = req.into_parts();
    let mut request = into_core_request_head(parts, MonotonicClock::default());
    if !explicit_empty_body(request.headers()) {
        *request.body_mut() = Body::from_external_stream(body.stream());
    }
    Ok(request)
}

fn explicit_empty_body(headers: &HeaderMap) -> bool {
    use edgezero_core::http::header::{CONTENT_LENGTH, TRANSFER_ENCODING};
    let mut lengths = headers.get_all(CONTENT_LENGTH).iter();
    !headers.contains_key(TRANSFER_ENCODING)
        && lengths.next().is_some_and(|field| {
            field.to_str().is_ok_and(|text| {
                let trimmed = text.trim();
                !trimmed.is_empty() && trimmed.bytes().all(|byte| byte == b'0')
            })
        })
        && lengths.next().is_none()
}

/// Begins canonical detached delivery of an assembly error without a configured app.
///
/// Releases the unread request. The supplied start and clock must share a domain; the finite
/// default write deadline starts before assembly. No configured app callbacks or headers apply.
///
/// # Errors
/// Returns a category-safe delivery error if conversion and its bounded fallback both fail.
#[inline]
pub fn send_assembly_error(
    req: SpinRequest,
    error: EdgeError,
    request_start: MonotonicInstant,
    clock: MonotonicClock,
) -> Result<SpinResponse, EdgeError> {
    let method = req.method().clone();
    drop(req);
    from_egress_response(App::assembly_error_egress(
        error,
        method,
        request_start,
        clock,
    ))
}

fn into_core_request_head(parts: RequestParts, outbound_clock: MonotonicClock) -> Request {
    let ingress = capture_request_ingress(&parts.uri);
    let context = context_from_headers(&parts.headers);

    let mut request = Request::from_parts(parts, Body::empty());

    request.extensions_mut().insert(ingress);
    SpinRequestContext::insert(&mut request, context);
    request
        .extensions_mut()
        .insert(outbound_client(outbound_clock));
    request.extensions_mut().insert(unsupported_handle());

    request
}

fn into_core_request_head_for_app(parts: RequestParts, app: &App) -> Request {
    into_core_request_head(parts, app.monotonic_clock())
}

fn outbound_client(clock: MonotonicClock) -> HttpClient {
    HttpClient::with_client(SpinOutboundClient::with_time(native_time(clock)))
}

fn deadline_body_with_timer<Source, SourceError, Timer, MakeTimer>(
    source: Source,
    deadline: Deadline,
    monotonic_clock: MonotonicClock,
    make_timer: MakeTimer,
) -> Body
where
    Source: futures_util::Stream<Item = Result<bytes::Bytes, SourceError>> + 'static,
    SourceError: Into<anyhow::Error> + 'static,
    Timer: Future<Output = ()> + 'static,
    MakeTimer: Fn(Duration) -> Timer + Clone + 'static,
{
    let boxed_stream = source.map_err(Into::into).boxed_local();
    let stream = unfold(Some(boxed_stream), move |stream_state| {
        let clock = monotonic_clock.clone();
        let timer_factory = make_timer.clone();
        async move {
            let mut body_stream = stream_state?;
            let item = {
                let next_item = body_stream.next();
                futures_util::pin_mut!(next_item);
                loop {
                    let Some(remaining) = deadline.remaining_at(clock.now()) else {
                        return Some((
                            Err(EdgeError::request_timeout(
                                "inbound body read deadline exceeded",
                            )),
                            None,
                        ));
                    };
                    let timer = timer_factory(remaining);
                    futures_util::pin_mut!(timer);
                    match select(timer, next_item.as_mut()).await {
                        // An early timer wake re-arms for the time that remains.
                        Either::Left(((), _next_item)) => {}
                        Either::Right((item, _timer)) => break item,
                    }
                }
            };
            if deadline.is_expired_at(clock.now()) {
                return Some((
                    Err(EdgeError::request_timeout(
                        "inbound body read deadline exceeded",
                    )),
                    None,
                ));
            }
            match item {
                Some(Ok(bytes)) => Some((Ok(bytes), Some(body_stream))),
                Some(Err(error)) => Some((Err(EdgeError::internal(error)), None)),
                None => None,
            }
        }
    });
    Body::from_stream(stream)
}

/// Dispatch a Spin request through the `EdgeZero` router using the `"default"`
/// KV store label.
///
/// This is a low-level manual path. It does not read `EDGEZERO__*` environment
/// config and therefore does not honor baked store metadata for KV, config, or
/// secret stores. Prefer [`crate::run_app`] for normal dispatch.
///
/// # Errors
/// Returns [`anyhow::Error`] if KV open fails for `"default"`, the request
/// cannot be converted, the router dispatch fails, or response translation
/// fails.
#[inline]
pub async fn dispatch(app: &App, req: SpinRequest) -> anyhow::Result<SpinResponse> {
    let request_start = app.monotonic_now();
    dispatch_with_kv_label_at(app, req, "default", request_start).await
}

/// Dispatch a Spin request through the `EdgeZero` router and return
/// a Spin-compatible response, opening the KV store under `kv_label`.
///
/// Injects all available stores into request extensions:
/// - `ConfigStoreHandle` backed by `SpinConfigStore` bound to `kv_label`
///   (KV-backed since 2026-Q3; was variables-backed before that). The
///   same label opens the config-store backend as the KV store on this
///   low-level path — registry-aware callers should use [`run_app`]
///   instead, which resolves per-id labels from `EDGEZERO__STORES__CONFIG__<ID>__NAME`.
/// - `KvHandle` backed by `SpinKvStore` opened on `kv_label` (best-effort;
///   logged and omitted if the label is not declared in `spin.toml`)
/// - `SecretHandle` backed by `SpinSecretStore` (Spin component variables)
///
/// Pass the label that matches your `spin.toml` `key_value_stores` entry —
/// the same value `EDGEZERO__STORES__KV__<ID>__NAME` resolves to at runtime.
///
/// # Errors
/// Returns [`anyhow::Error`] if KV open fails when the store is required,
/// if the request cannot be converted, if the router dispatch fails, or if
/// response translation fails. Config opening occurs during extraction.
#[inline]
pub async fn dispatch_with_kv_label(
    app: &App,
    req: SpinRequest,
    kv_label: &str,
) -> anyhow::Result<SpinResponse> {
    let request_start = app.monotonic_now();
    dispatch_with_kv_label_at(app, req, kv_label, request_start).await
}

async fn dispatch_with_kv_label_at(
    app: &App,
    req: SpinRequest,
    kv_label: &str,
    request_start: MonotonicInstant,
) -> anyhow::Result<SpinResponse> {
    crate::in_outbound_callback(async move {
        let stores = Stores {
            config_store: Some(config_handle(kv_label.to_owned())),
            kv: resolve_kv_handle(kv_label, false).await?,
            secrets: resolve_secret_handle(true),
            ..Default::default()
        };
        dispatch_with_handles(app, req, stores, request_start).await
    })
    .await
}

pub(crate) async fn dispatch_with_handles(
    app: &App,
    req: SpinRequest,
    stores: Stores,
    request_start: MonotonicInstant,
) -> anyhow::Result<SpinResponse> {
    dispatch_with_handles_and(app, req, stores, request_start, from_egress_response).await
}

async fn dispatch_with_handles_and<Output, Deliver>(
    app: &App,
    req: SpinRequest,
    stores: Stores,
    request_start: MonotonicInstant,
    deliver: Deliver,
) -> anyhow::Result<Output>
where
    Deliver: FnOnce(ResponseEgressEnvelope) -> Result<Output, EdgeError>,
{
    crate::in_outbound_callback(async move {
        let (parts, native_body) = req.into_parts();
        let core_request = into_core_request_head_for_app(parts, app);
        dispatch_ingress_stream_and(
            app,
            core_request,
            stores,
            request_start,
            move || Ok(native_body.stream()),
            deliver,
        )
        .await
    })
    .await
}

async fn dispatch_ingress_stream_and<Source, SourceError, MakeSource, Output, Deliver>(
    app: &App,
    head_request: Request,
    stores: Stores,
    request_start: MonotonicInstant,
    make_source: MakeSource,
    deliver: Deliver,
) -> anyhow::Result<Output>
where
    Source: futures_util::Stream<Item = Result<bytes::Bytes, SourceError>> + 'static,
    SourceError: Into<anyhow::Error> + 'static,
    MakeSource: FnOnce() -> Result<Source, EdgeError>,
    Deliver: FnOnce(ResponseEgressEnvelope) -> Result<Output, EdgeError>,
{
    dispatch_ingress_stream_with_timer_and(
        app,
        head_request,
        stores,
        request_start,
        make_source,
        sleep,
        deliver,
        &SpinSecretStore::new(),
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "inject the credential backend independently of source construction, timing and delivery"
)]
async fn dispatch_ingress_stream_with_timer_and<
    Source,
    SourceError,
    MakeSource,
    Timer,
    MakeTimer,
    Output,
    Deliver,
>(
    app: &App,
    mut head_request: Request,
    stores: Stores,
    request_start: MonotonicInstant,
    make_source: MakeSource,
    make_timer: MakeTimer,
    deliver: Deliver,
    geo_secrets: &dyn SecretStore,
) -> anyhow::Result<Output>
where
    Source: futures_util::Stream<Item = Result<bytes::Bytes, SourceError>> + 'static,
    SourceError: Into<anyhow::Error> + 'static,
    MakeSource: FnOnce() -> Result<Source, EdgeError>,
    Timer: Future<Output = ()> + 'static,
    MakeTimer: Fn(Duration) -> Timer + Clone + 'static,
    Deliver: FnOnce(ResponseEgressEnvelope) -> Result<Output, EdgeError>,
{
    crate::in_outbound_callback(async move {
        head_request
            .extensions_mut()
            .insert(outbound_client(app.monotonic_clock()));
        let request_method = head_request.method().clone();
        // Account the original credential bytes, but never retain them in the
        // cloned head that admission callbacks inspect.
        let head_validation = IngressHeadParts::from_request(
            &head_request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        )
        .validate_normalized(app.ingress_head_limits());
        let geo_input = capture_inputs(head_request.headers_mut());
        if let Err(error) = head_validation {
            let egress = detached_error_envelope(app, error, request_method, request_start)?;
            return Ok(deliver(egress)?);
        }
        let head_parts = IngressHeadParts::from_request(
            &head_request,
            IngressHeadAccounting::HostManaged,
            IngressFraming::HostManaged,
        );
        let prepared = match app.begin_ingress(head_parts, request_start) {
            Ok(outcome) => match outcome {
                IngressBeginOutcome::Admitted(prepared) => prepared,
                IngressBeginOutcome::Refused(response) => {
                    return Ok(deliver(response)?);
                }
                IngressBeginOutcome::Aborted => {
                    return Err(anyhow::anyhow!("ingress admission aborted"));
                }
                _ => {
                    let egress = detached_error_envelope(
                        app,
                        EdgeError::internal(anyhow::anyhow!(
                            "unsupported ingress admission outcome"
                        )),
                        request_method,
                        request_start,
                    )?;
                    return Ok(deliver(egress)?);
                }
            },
            Err(error) => {
                let egress = detached_error_envelope(app, error, request_method, request_start)?;
                return Ok(deliver(egress)?);
            }
        };
        let (geo, client_info) = match &stores.client_source {
            SpinClientSource::AuthenticatedGeo(selection) => {
                let clock = prepared.monotonic_clock();
                let deadline = prepared.read_deadline();
                let admission = selection
                    .authenticate(geo_input, &clock, deadline, geo_secrets)
                    .await;
                let handle = selection.handle(stores.kv_registry.as_ref());
                let geo = selection
                    .lookup(admission, &clock, deadline, handle, make_timer.clone())
                    .await;
                (geo, admission.client_info())
            }
            SpinClientSource::DirectIngress => (
                GeoOutcome::NoSelection,
                direct_ingress_client_info(head_request.headers()),
            ),
            SpinClientSource::Off => (GeoOutcome::NoSelection, ClientInfo::not_exposed()),
        };
        if !explicit_empty_body(head_request.headers()) {
            let source = match make_source() {
                Ok(source) => source,
                Err(error) => return Ok(deliver(app.admitted_error_egress(prepared, error))?),
            };
            *head_request.body_mut() = deadline_body_with_timer(
                source,
                prepared.read_deadline(),
                prepared.monotonic_clock(),
                make_timer,
            );
        }
        dispatch_core_request(
            app,
            head_request,
            stores,
            prepared,
            (geo, client_info),
            deliver,
        )
        .await
    })
    .await
}

async fn dispatch_core_request<Output, Deliver>(
    app: &App,
    mut core_request: Request,
    stores: Stores,
    prepared: PreparedIngress,
    (geo, client_info): (GeoOutcome, ClientInfo),
    deliver: Deliver,
) -> anyhow::Result<Output>
where
    Deliver: FnOnce(ResponseEgressEnvelope) -> Result<Output, EdgeError>,
{
    // Hard-cutoff: see fastly's `dispatch_core_request`
    // for the rationale. Only registries go into extensions —
    // legacy bare handles are synthesised into a one-id registry
    // at the dispatch boundary.
    let (config_registry, kv_registry, secret_registry) = synthesise_store_registries(stores);
    if !app.record_store_requirements().is_empty() {
        let validation = kv_registry
            .as_ref()
            .ok_or_else(|| KvError::Validation("required record registry missing".to_owned()))
            .and_then(|registry| {
                registry.validate_record_requirements(app.record_store_requirements())
            });
        if let Err(error) = validation {
            // A missing or mismatched record binding is a deployment fault, not a client error.
            let response_error = if matches!(error, KvError::Unsupported { .. }) {
                EdgeError::from(error)
            } else {
                EdgeError::internal(error)
            };
            return Ok(deliver(
                app.admitted_error_egress(prepared, response_error),
            )?);
        }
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
    let response = Box::pin(app.dispatch_admitted_with_client_info(
        prepared,
        core_request,
        FrameworkErrorDetail::Default,
        geo,
        client_info,
    ))
    .await;
    Ok(deliver(response)?)
}

/// Dispatch with per-id store registries built from baked metadata.
///
/// Spin capability map:
/// - KV: **Multi** — each declared id lazily opens its [`SpinKvStore`] on use under the
///   label resolved from `EDGEZERO__STORES__KV__<ID>__NAME`. Optional
///   `EDGEZERO__STORES__KV__<ID>__MAX_LIST_KEYS` overrides the paging cap.
///   A settled open failure is typed and retained for that request only.
/// - Config: **Multi** — each declared id binds its own [`SpinConfigStore`]
///   under the label resolved from `EDGEZERO__STORES__CONFIG__<ID>__NAME`.
///   KV-backed under the hood (was variables-backed up through 2026-Q2).
/// - Secrets: **Single** — every declared id maps to the one shared
///   [`SpinSecretStore`] (flat variable namespace).
pub(crate) async fn dispatch_with_registries(
    app: &App,
    req: SpinRequest,
    config_meta: Option<StoreMetadata>,
    kv_meta: Option<StoreMetadata>,
    secret_meta: Option<StoreMetadata>,
    env: &EnvConfig,
    client_source: SpinClientSource,
) -> anyhow::Result<SpinResponse> {
    let request_start = app.monotonic_now();
    let kv_registry = build_kv_registry(kv_meta, env);
    let config_registry = build_config_registry(config_meta, env);
    let secret_registry = build_secret_registry(secret_meta, env);
    dispatch_with_handles(
        app,
        req,
        Stores {
            client_source,
            config_registry,
            kv_registry,
            secret_registry,
            ..Default::default()
        },
        request_start,
    )
    .await
}

/// Pure synthesis: collapse a `Stores` (which may carry both a
/// wired multi-id registry AND a legacy bare handle) into the
/// three registries that go into request extensions. Precedence
/// is "registry wins": a wired registry is taken verbatim; only
/// in its absence is a bare handle wrapped into a one-id registry
/// keyed under `"default"`. Pulled out as a pure function so the
/// precedence contract is unit-testable without spinning up a
/// real Spin `Request` and async dispatcher.
fn synthesise_store_registries(
    stores: Stores,
) -> (
    Option<ConfigRegistry>,
    Option<KvRegistry>,
    Option<SecretRegistry>,
) {
    let config_registry = stores.config_registry.or_else(|| {
        stores.config_store.map(|handle| {
            ConfigRegistry::single_id(
                "default".to_owned(),
                ConfigStoreBinding {
                    handle,
                    default_key: "default".to_owned(),
                },
            )
        })
    });
    let kv_registry = stores.kv_registry.or_else(|| {
        stores
            .kv
            .map(|handle| KvRegistry::single_id("default".to_owned(), handle))
    });
    let secret_registry = stores.secret_registry.or_else(|| {
        stores.secrets.map(|handle| {
            SecretRegistry::single_id(
                "default".to_owned(),
                BoundSecretStore::new(handle, "default".to_owned()),
            )
        })
    });
    (config_registry, kv_registry, secret_registry)
}

fn build_kv_registry(kv_meta: Option<StoreMetadata>, env: &EnvConfig) -> Option<KvRegistry> {
    let meta = kv_meta?;
    let mut by_id: BTreeMap<String, KvHandle> = BTreeMap::new();
    for id in meta.ids {
        let label = env.store_name("kv", id);
        let max_list_keys = env
            .store_setting("kv", id, "MAX_LIST_KEYS")
            .and_then(|raw| raw.parse::<usize>().ok())
            .unwrap_or(DEFAULT_MAX_LIST_KEYS);
        by_id.insert(
            (*id).to_owned(),
            KvHandle::new(Arc::new(SpinKvStore::declared(id, label, max_list_keys))),
        );
    }
    StoreRegistry::from_parts(by_id, meta.default.to_owned())
}

fn build_config_registry(
    config_meta: Option<StoreMetadata>,
    env: &EnvConfig,
) -> Option<ConfigRegistry> {
    let meta = config_meta?;
    // Bind every declared id without host calls. Opening inside `get_bounded`
    // lets admission run first and subjects the open to extraction's deadline.
    let mut by_id: BTreeMap<String, ConfigStoreBinding> = BTreeMap::new();
    for id in meta.ids {
        let label = env.store_name("config", id);
        by_id.insert(
            (*id).to_owned(),
            ConfigStoreBinding {
                handle: config_handle(label),
                default_key: env.store_key("config", id),
            },
        );
    }
    StoreRegistry::from_parts(by_id, meta.default.to_owned())
}

fn build_secret_registry(
    secret_meta: Option<StoreMetadata>,
    env: &EnvConfig,
) -> Option<SecretRegistry> {
    let meta = secret_meta?;
    // Spin is `Single` for secrets: every id resolves to the same flat
    // variable store. `SpinSecretStore::get_bytes` ignores `store_name`
    // (logs a debug if non-empty), so the per-id bound name is
    // observable only via [`BoundSecretStore::store_name`]. Construction
    // is infallible.
    let handle = SecretHandle::new(Arc::new(SpinSecretStore::new()));
    let mut by_id: BTreeMap<String, BoundSecretStore> = BTreeMap::new();
    for id in meta.ids {
        let store_name = env.store_name("secrets", id);
        by_id.insert(
            (*id).to_owned(),
            BoundSecretStore::new(handle.clone(), store_name),
        );
    }
    StoreRegistry::from_parts(by_id, meta.default.to_owned())
}

fn config_handle(label: String) -> ConfigStoreHandle {
    ConfigStoreHandle::new(Arc::new(SpinConfigStore::for_label(label)))
}

async fn resolve_kv_handle(kv_label: &str, kv_required: bool) -> anyhow::Result<Option<KvHandle>> {
    match SpinKvStore::open(kv_label).await {
        Ok(store) => Ok(Some(KvHandle::new(Arc::new(store)))),
        Err(err) => {
            if kv_required {
                return Err(anyhow::anyhow!(
                    "Spin KV store '{kv_label}' is explicitly configured but could not be opened: {err}"
                ));
            }
            log::warn!(
                "SpinKvStore: could not open KV store (label {kv_label:?}); \
                 KV operations will be unavailable: {err}"
            );
            Ok(None)
        }
    }
}

fn resolve_secret_handle(secrets_enabled: bool) -> Option<SecretHandle> {
    if !secrets_enabled {
        return None;
    }
    Some(SecretHandle::new(Arc::new(SpinSecretStore::new())))
}

#[cfg(test)]
mod synthesis_tests {
    use super::*;
    use bytes::Bytes;
    use edgezero_core::ResponseEgressCompletion;
    use edgezero_core::config_store::{
        BoundedStoreRead, ConfigStore, ConfigStoreError, ConfigStoreHandle,
        finish_bounded_config_read,
    };
    use edgezero_core::context::RequestContext;
    use edgezero_core::http::Response;
    use edgezero_core::ingress::{AdmissionDecision, IngressGrant};
    use edgezero_core::key_value_store::{KvStore, NoopKvStore};
    use edgezero_core::router::RouterService;
    use edgezero_core::secret_store::{NoopSecretStore, SecretHandle};
    use futures_util::stream::{iter, pending};
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::collections::VecDeque;
    use std::future::{Pending, pending as pending_timer};
    use std::io::Error as IoError;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct StubConfig;
    #[async_trait::async_trait(?Send)]
    impl ConfigStore for StubConfig {
        async fn get(
            &self,
            _key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            Ok(None)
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

    fn kv_handle() -> KvHandle {
        let store: Arc<dyn KvStore> = Arc::new(NoopKvStore);
        KvHandle::new(store)
    }

    fn config_handle() -> ConfigStoreHandle {
        ConfigStoreHandle::new(Arc::new(StubConfig))
    }

    fn secret_handle() -> SecretHandle {
        SecretHandle::new(Arc::new(NoopSecretStore))
    }

    #[test]
    fn inbound_body_read_rearms_after_an_early_timer_wake() {
        let timer_calls = Rc::new(Cell::new(0_u8));
        let observed_timer_calls = Rc::clone(&timer_calls);
        let body = deadline_body_with_timer(
            iter([Ok::<_, IoError>(Bytes::from_static(b"body"))]),
            Deadline::after(Duration::from_secs(1)),
            MonotonicClock::default(),
            move |_| {
                let early_wake = observed_timer_calls.get() == 0;
                observed_timer_calls.set(observed_timer_calls.get() + 1);
                async move {
                    if !early_wake {
                        pending_timer::<()>().await;
                    }
                }
            },
        );

        let bytes = block_on(body.into_bytes_bounded(16))
            .expect("source item must win after an early timer wake");

        assert_eq!(bytes, "body");
        assert_eq!(timer_calls.get(), 3);
    }

    #[test]
    fn explicit_zero_length_skips_source_after_read_deadline() {
        #[edgezero_core::action]
        async fn forwarded(ctx: RequestContext) -> Result<Response, EdgeError> {
            let request = ctx.into_request()?;
            let buffered = !request.body().is_stream();
            assert!(request.into_body().into_bytes_bounded(8).await?.is_empty());
            assert!(buffered, "certified empty body must stay buffered");
            Ok(Response::new(Body::empty()))
        }

        for (headers, status, constructions) in [
            (vec![("content-length", "0")], 200, 0),
            (vec![], 408, 1),
            (
                vec![("content-length", "0"), ("transfer-encoding", "chunked")],
                400,
                0,
            ),
            (
                vec![("content-length", "0"), ("content-length", "0")],
                400,
                0,
            ),
            (vec![("content-length", "invalid")], 400, 0),
        ] {
            let now = MonotonicInstant::now();
            let mut app = App::new(RouterService::builder().get("/forward", forwarded).build());
            app.set_monotonic_clock(MonotonicClock::new(move || now));
            app.set_ingress_admission_policy(|head| {
                assert_eq!(head.framing(), IngressFraming::HostManaged);
                AdmissionDecision::Admit {
                    completion: ResponseEgressCompletion::empty(),
                    grant: IngressGrant::empty(),
                    read_deadline: head.read_deadline_after(Duration::ZERO),
                }
            });
            let mut request = request_builder().uri("/forward");
            for (name, value) in headers {
                request = request.header(name, value);
            }
            let constructed = Rc::new(Cell::new(0_u8));
            let count = Rc::clone(&constructed);
            let mut envelope = block_on(dispatch_ingress_stream_with_timer_and(
                &app,
                request.body(Body::empty()).expect("head"),
                Stores::default(),
                now,
                move || {
                    count.set(count.get() + 1);
                    Ok(pending::<Result<Bytes, IoError>>())
                },
                |_| -> Pending<()> { panic!("expired read must not construct a timer") },
                Ok,
                &test_support::GeoSecret::missing(),
            ))
            .expect("response");
            assert_eq!(envelope.response_mut().status().as_u16(), status);
            assert_eq!(constructed.get(), constructions);
        }
    }

    #[test]
    fn unbound_record_requirements_answer_server_errors_on_every_route() {
        struct Layout;
        impl edgezero_core::RecordKeyLayout for Layout {
            fn id(&self) -> &'static str {
                "spin.record-dispatch"
            }

            fn partition_prefix<'key>(&self, _key: &'key str) -> Result<&'key str, KvError> {
                Ok("group/")
            }

            fn validate(&self) -> Result<(), KvError> {
                Ok(())
            }

            fn validate_partition(&self, _prefix: &str) -> Result<(), KvError> {
                Ok(())
            }

            fn version(&self) -> u32 {
                1
            }
        }

        // A missing registry or an unregistered ID is a deployment fault, while an
        // ordinary-only binding keeps the unsupported-records answer.
        for (id, kv, status) in [
            ("identity", None, 500),
            ("identity", Some(kv_handle()), 500),
            ("default", Some(kv_handle()), 501),
        ] {
            let mut app = App::new(
                RouterService::builder()
                    .get("/plain", |_ctx: RequestContext| async {
                        Ok::<_, EdgeError>("plain")
                    })
                    .build(),
            );
            app.require_record_store(id, Layout).unwrap();
            let mut envelope = block_on(dispatch_ingress_stream_with_timer_and(
                &app,
                request_builder()
                    .uri("/plain")
                    .body(Body::empty())
                    .expect("head"),
                Stores {
                    kv,
                    ..Default::default()
                },
                app.monotonic_now(),
                || Ok(iter(Vec::<Result<Bytes, IoError>>::new())),
                |_| pending_timer::<()>(),
                Ok,
                &test_support::GeoSecret::missing(),
            ))
            .expect("response");
            assert_eq!(envelope.response_mut().status().as_u16(), status, "{id}");
        }
    }

    #[test]
    fn synthesis_wraps_bare_kv_handle_under_default_when_no_registry() {
        let stores = Stores {
            kv: Some(kv_handle()),
            ..Default::default()
        };
        let (config, kv, secret) = synthesise_store_registries(stores);
        assert!(config.is_none(), "no config registry without input");
        assert!(secret.is_none(), "no secret registry without input");
        let kv_registry = kv.expect("kv registry synthesised");
        assert_eq!(
            kv_registry.default_id(),
            "default",
            "bare kv keyed under default"
        );
        assert!(
            kv_registry.named("other").is_none(),
            "no other id synthesised"
        );
    }

    #[test]
    fn production_head_conversion_installs_the_exact_application_outbound_clock() {
        let start = MonotonicInstant::now();
        let completed = start
            .checked_add(Duration::from_millis(7))
            .expect("completed instant");
        let observations = Arc::new(Mutex::new(VecDeque::from([start, completed])));
        let clock_observations = Arc::clone(&observations);
        let mut app = App::new(RouterService::builder().build());
        app.set_monotonic_clock(MonotonicClock::new(move || {
            clock_observations
                .lock()
                .expect("clock observations")
                .pop_front()
                .expect("clock observation")
        }));
        let request = request_builder()
            .method(Method::GET)
            .uri("http://example.test/clock")
            .body(Body::empty())
            .expect("request");
        let (parts, _body) = request.into_parts();
        let core_request = into_core_request_head_for_app(parts, &app);
        let client = core_request
            .extensions()
            .get::<HttpClient>()
            .cloned()
            .expect("HTTP client");
        let outbound_request = edgezero_core::OutboundRequest::get("https://example.com/")
            .expect("request")
            .stream_response();

        let results = block_on(client.send_all_until(
            vec![outbound_request],
            Deadline::after(Duration::from_secs(1)),
        ))
        .expect("valid batch driver");

        assert_eq!(
            match &results.slots()[0] {
                edgezero_core::OutboundCollectedSlot::Resolved(result) => result.elapsed,
                edgezero_core::OutboundCollectedSlot::AlreadyDelivered
                | edgezero_core::OutboundCollectedSlot::Unresolved =>
                    panic!("expected resolved outbound slot"),
            },
            Duration::from_millis(7)
        );
    }

    #[test]
    fn synthesis_registry_wins_over_bare_handle_when_both_wired() {
        let mut by_id: BTreeMap<String, KvHandle> = BTreeMap::new();
        by_id.insert("sessions".to_owned(), kv_handle());
        let registry = KvRegistry::new(by_id, "sessions".to_owned());
        let stores = Stores {
            kv: Some(kv_handle()),
            kv_registry: Some(registry),
            ..Default::default()
        };
        let (_, kv, _) = synthesise_store_registries(stores);
        let kv_registry = kv.expect("registry survives");
        assert_eq!(kv_registry.default_id(), "sessions", "wired default wins");
        assert!(
            kv_registry.named("default").is_none(),
            "bare handle's `default` synth NOT merged in"
        );
    }

    #[test]
    fn synthesis_returns_none_for_each_kind_with_no_wiring() {
        let (config, kv, secret) = synthesise_store_registries(Stores::default());
        assert!(
            config.is_none() && kv.is_none() && secret.is_none(),
            "all registries empty"
        );
    }

    #[test]
    fn synthesis_handles_config_and_secret_bare_handles_symmetrically() {
        let stores = Stores {
            config_store: Some(config_handle()),
            secrets: Some(secret_handle()),
            ..Default::default()
        };
        let (config, _, secret) = synthesise_store_registries(stores);
        assert_eq!(
            config.expect("config").default_id(),
            "default",
            "config synth under default"
        );
        let secret_registry = secret.expect("secret");
        assert_eq!(
            secret_registry.default_id(),
            "default",
            "secret synth under default"
        );
        // BoundSecretStore binds the synthesised secret to platform
        // store name "default". A handler reading via
        // `ctx.secret_store_default()?.require_str(key)` resolves
        // the spin variable literally named "default"; if the
        // operator's spin.toml uses a different name, the runtime
        // require_str() surfaces a clear variable-name error
        // rather than a silent miss.
        assert_eq!(
            secret_registry.default().expect("bound").store_name(),
            "default",
            "bound name copied verbatim"
        );
    }

    /// Spec 12.7 / plan line 1526: `EDGEZERO__STORES__CONFIG__<ID>__KEY`
    /// must surface as `ConfigStoreBinding.default_key`.
    ///
    /// `build_config_registry` binds labels without opening the host store;
    /// this test exercises the env-resolution layer used by that builder.
    /// Platform-integration coverage relies on the E2 smoke scripts.
    #[test]
    fn config_default_key_env_override_resolved() {
        let env = EnvConfig::from_vars([(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__KEY",
            "app_config_staging",
        )]);
        assert_eq!(
            env.store_key("config", "app_config"),
            "app_config_staging",
            "env override must propagate to the key resolved by build_config_registry"
        );
    }
}
