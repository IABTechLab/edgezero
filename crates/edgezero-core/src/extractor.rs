use std::any;
use std::fmt;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;

use async_trait::async_trait;
use http::header;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor,
};
use validator::Validate;

use crate::app_config::{AppConfigMeta, SecretField, SecretKind, SecretPathSegment};
use crate::blob_envelope::{BlobEnvelope, BlobEnvelopeError};
use crate::config_diagnostics::ValidationReport;
use crate::config_store::{ConfigExtractionLimits, ConfigStoreError, ConfigStoreHandle};
use crate::context::{DEFAULT_INBOUND_FORM_BYTES, RequestContext};
use crate::error::{EdgeError, StoreExtractionReason};
use crate::http::HeaderMap;
use crate::ingress::CheckedEffectiveHost;
use crate::media_type::has_json_content_type;
use crate::secret_store::SecretError;
use crate::store_registry::{
    BoundConfigStore, BoundKvStore, BoundSecretStore, ConfigRegistry, ConfigStoreBinding,
    KvRegistry, SecretRegistry,
};
use crate::time::{Deadline, MonotonicClock};
use serde::de::IntoDeserializer as _;

#[async_trait(?Send)]
pub trait FromRequest: Sized {
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError>;
}

pub struct Json<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for Json<T>
where
    T: DeserializeOwned + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        require_json_content_type(ctx)?;
        ctx.json_within(ctx.json_body_default()).await.map(Json)
    }
}

impl<T> Deref for Json<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for Json<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> Json<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct ValidatedJson<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for ValidatedJson<T>
where
    T: DeserializeOwned + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let Json(value) = Json::<T>::from_request(ctx).await?;
        value.validate().map_err(|err| ctx.validation_error(&err))?;
        Ok(ValidatedJson(value))
    }
}

/// Validated JSON extractor with a compile-time byte cap.
pub struct ValidatedJsonWithin<T, const MAX: usize>(pub T);

#[async_trait(?Send)]
impl<T, const MAX: usize> FromRequest for ValidatedJsonWithin<T, MAX>
where
    T: DeserializeOwned + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        require_json_content_type(ctx)?;
        let value: T = ctx.json_within(MAX).await?;
        value.validate().map_err(|err| ctx.validation_error(&err))?;
        Ok(Self(value))
    }
}

impl<T, const MAX: usize> Deref for ValidatedJsonWithin<T, MAX> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T, const MAX: usize> DerefMut for ValidatedJsonWithin<T, MAX> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T, const MAX: usize> ValidatedJsonWithin<T, MAX> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> Deref for ValidatedJson<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for ValidatedJson<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> ValidatedJson<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct Headers(pub HeaderMap);

#[async_trait(?Send)]
impl FromRequest for Headers {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        Ok(Headers(ctx.headers().clone()))
    }
}

impl Deref for Headers {
    type Target = HeaderMap;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Headers {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Headers {
    #[must_use]
    #[inline]
    pub fn into_inner(self) -> HeaderMap {
        self.0
    }
}

/// Extracts the host from the standard `Host` header.
///
/// Falls back to "localhost" if the header is not present.
///
/// # Example
/// ```ignore
/// #[action]
/// pub async fn handler(Host(host): Host) -> Response {
///     // host contains the hostname from the Host header
/// }
/// ```
pub struct Host(pub String);

#[async_trait(?Send)]
impl FromRequest for Host {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let headers = ctx.headers();
        let host = headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("localhost")
            .to_owned();
        Ok(Host(host))
    }
}

impl Deref for Host {
    type Target = String;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Host {
    #[must_use]
    #[inline]
    pub fn into_inner(self) -> String {
        self.0
    }
}

/// Extracts the effective host from the request, preferring a forwarded host.
///
/// Only the managed Axum host checks this value. It inserts [`CheckedEffectiveHost`], and this
/// extractor returns its trust-checked authority, or "localhost" when that is unavailable,
/// without reading raw forwarding headers.
///
/// Everywhere else, including Fastly, Cloudflare, Spin and Axum's low-level
/// `request::into_core_request` converter, it reads raw request headers in this order:
/// 1. `X-Forwarded-Host`
/// 2. `Host`
/// 3. Falls back to "localhost" if neither is present
///
/// There any client can set `X-Forwarded-Host`, so the value is client-controlled. Do not use it
/// for redirects, cache keys or tenant routing unless a proxy you control sets or removes that
/// header before the request reaches the application.
///
/// # Example
/// ```ignore
/// #[action]
/// pub async fn handler(ForwardedHost(host): ForwardedHost) -> Response {
///     // host contains the effective hostname (X-Forwarded-Host or Host)
/// }
/// ```
pub struct ForwardedHost(pub String);

#[async_trait(?Send)]
impl FromRequest for ForwardedHost {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        if let Some(checked) = ctx.extensions().get::<CheckedEffectiveHost>() {
            return Ok(Self(checked.authority().unwrap_or("localhost").to_owned()));
        }
        // Legacy unmanaged paths retain their existing raw-header behavior.
        let headers = ctx.headers();
        let host = headers
            .get("x-forwarded-host")
            .or_else(|| headers.get(header::HOST))
            .and_then(|value| value.to_str().ok())
            .unwrap_or("localhost")
            .to_owned();
        Ok(ForwardedHost(host))
    }
}

impl Deref for ForwardedHost {
    type Target = String;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl ForwardedHost {
    #[must_use]
    #[inline]
    pub fn into_inner(self) -> String {
        self.0
    }
}

pub struct Query<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for Query<T>
where
    T: DeserializeOwned + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        ctx.query().map(Query)
    }
}

impl<T> Deref for Query<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for Query<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> Query<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct ValidatedQuery<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for ValidatedQuery<T>
where
    T: DeserializeOwned + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let Query(value) = Query::<T>::from_request(ctx).await?;
        value.validate().map_err(|err| ctx.validation_error(&err))?;
        Ok(ValidatedQuery(value))
    }
}

impl<T> Deref for ValidatedQuery<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for ValidatedQuery<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> ValidatedQuery<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct Path<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for Path<T>
where
    T: DeserializeOwned + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        ctx.path().map(Path)
    }
}

impl<T> Deref for Path<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for Path<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> Path<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct ValidatedPath<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for ValidatedPath<T>
where
    T: DeserializeOwned + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let Path(value) = Path::<T>::from_request(ctx).await?;
        value.validate().map_err(|err| ctx.validation_error(&err))?;
        Ok(ValidatedPath(value))
    }
}

impl<T> Deref for ValidatedPath<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for ValidatedPath<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> ValidatedPath<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct Form<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for Form<T>
where
    T: DeserializeOwned + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        ctx.form_within(DEFAULT_INBOUND_FORM_BYTES).await.map(Form)
    }
}

impl<T> Deref for Form<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for Form<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> Form<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

pub struct ValidatedForm<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for ValidatedForm<T>
where
    T: DeserializeOwned + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let Form(value) = Form::<T>::from_request(ctx).await?;
        value.validate().map_err(|err| ctx.validation_error(&err))?;
        Ok(ValidatedForm(value))
    }
}

impl<T> Deref for ValidatedForm<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for ValidatedForm<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> ValidatedForm<T> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// Validated form extractor with a compile-time byte cap.
pub struct ValidatedFormWithin<T, const MAX: usize>(pub T);

#[async_trait(?Send)]
impl<T, const MAX: usize> FromRequest for ValidatedFormWithin<T, MAX>
where
    T: DeserializeOwned + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let value: T = ctx.form_within(MAX).await?;
        value.validate().map_err(|err| ctx.validation_error(&err))?;
        Ok(Self(value))
    }
}

impl<T, const MAX: usize> Deref for ValidatedFormWithin<T, MAX> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T, const MAX: usize> DerefMut for ValidatedFormWithin<T, MAX> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T, const MAX: usize> ValidatedFormWithin<T, MAX> {
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// Extractor that yields the per-request [`KvRegistry`].
///
/// Handlers pick a bound store by id at the call site:
///
/// ```ignore
/// #[action]
/// pub async fn handler(kv: Kv) -> Result<String, EdgeError> {
///     let store = kv.default().ok_or_else(|| EdgeError::internal(anyhow::anyhow!("no default kv")))?;
///     let count: i32 = store.get_or("visits", 0).await?;
///     store.put("visits", &(count + 1)).await?;
///     Ok(format!("visits: {}", count + 1))
/// }
/// ```
///
/// Or, for a non-default id:
///
/// ```ignore
/// let cache = kv.named("cache").ok_or_else(|| EdgeError::internal(anyhow::anyhow!("no `cache` kv")))?;
/// ```
#[derive(Clone, Debug)]
pub struct Kv(KvRegistry);

#[async_trait(?Send)]
impl FromRequest for Kv {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        // Spec hard-cutoff ( intro): no backward compatibility for
        // the pre-rewrite runtime store API. Pre-Stage-9.3 this
        // extractor silently synthesised a one-id registry from a
        // lone `ctx.kv_handle()` when no `KvRegistry` was wired,
        // which masked missing registry wiring. Adapter dispatchers
        // (axum / cloudflare / fastly / spin) now normalise
        // legacy bare-handle inputs to single-id registries at the
        // dispatch boundary, so this path no longer needs a
        // fallback — a missing registry is a real bug.
        ctx.extensions()
            .get::<KvRegistry>()
            .cloned()
            .map(Kv)
            .ok_or_else(|| {
                EdgeError::internal(anyhow::anyhow!(
                    "no kv store configured -- check [stores.kv] in edgezero.toml and platform bindings"
                ))
            })
    }
}

impl Kv {
    /// Resolve the default [`BoundKvStore`].
    #[must_use]
    #[inline]
    pub fn default(&self) -> Option<BoundKvStore> {
        self.0.default()
    }

    /// Resolve the [`BoundKvStore`] for `id`. Strict lookup — unknown ids
    /// yield `None`.
    #[must_use]
    #[inline]
    pub fn named(&self, id: &str) -> Option<BoundKvStore> {
        self.0.named(id)
    }

    /// Access the underlying registry directly (rarely needed; most handlers
    /// should use [`Self::default`] / [`Self::named`]).
    #[must_use]
    #[inline]
    pub fn registry(&self) -> &KvRegistry {
        &self.0
    }
}

/// Extractor for app-owned shared state registered via
/// [`RouterBuilder::with_state`]. Resolves by type from request extensions.
///
/// Typically `T = Arc<AppState>`. The registered value is cloned into every
/// request's extensions before dispatch; registering the same `T` twice is
/// last-write-wins.
///
/// ```ignore
/// use edgezero_core::extractor::State;
/// use std::sync::Arc;
///
/// #[edgezero_core::action]
/// async fn handle(State(state): State<Arc<AppState>>) -> Result<String, edgezero_core::error::EdgeError> {
///     Ok(state.greeting.clone())
/// }
/// ```
///
/// [`RouterBuilder::with_state`]: crate::router::RouterBuilder::with_state
pub struct State<T>(pub T);

#[async_trait(?Send)]
impl<T> FromRequest for State<T>
where
    T: Clone + Send + Sync + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        ctx.extension::<T>().map(State).ok_or_else(|| {
            EdgeError::internal(anyhow::anyhow!(
                "no `State<{}>` registered -- call RouterBuilder::with_state(..) before build()",
                any::type_name::<T>()
            ))
        })
    }
}

impl<T> Deref for State<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for State<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<T> State<T> {
    /// Consume the extractor and return the inner value.
    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// Extractor that yields the per-request [`SecretRegistry`].
///
/// The returned [`BoundSecretStore`] is pre-bound to a platform store name
/// (resolved per id from `EDGEZERO__STORES__SECRETS__<ID>__NAME`), so
/// handler code passes only the key:
///
/// ```ignore
/// #[action]
/// pub async fn handler(secrets: Secrets) -> Result<Response, EdgeError> {
///     let bound = secrets.default().ok_or_else(|| EdgeError::internal(anyhow::anyhow!("no secrets")))?;
///     let key = bound.require_str("API_KEY").await.map_err(EdgeError::from)?;
///     // ...
/// }
/// ```
#[derive(Clone, Debug)]
pub struct Secrets(SecretRegistry);

#[async_trait(?Send)]
impl FromRequest for Secrets {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        // Hard-cutoff: see `impl FromRequest for Kv`. Adapter
        // dispatchers normalise legacy bare-handle inputs to
        // single-id `SecretRegistry`s at the dispatch boundary.
        ctx.extensions()
            .get::<SecretRegistry>()
            .cloned()
            .map(Secrets)
            .ok_or_else(|| {
                EdgeError::internal(anyhow::anyhow!(
                    "no secret store configured -- check [stores.secrets] in edgezero.toml and platform bindings"
                ))
            })
    }
}

impl Secrets {
    /// Resolve the default [`BoundSecretStore`].
    #[must_use]
    #[inline]
    pub fn default(&self) -> Option<BoundSecretStore> {
        self.0.default()
    }

    /// Resolve the [`BoundSecretStore`] for `id`. Strict lookup — unknown ids
    /// yield `None`.
    #[must_use]
    #[inline]
    pub fn named(&self, id: &str) -> Option<BoundSecretStore> {
        self.0.named(id)
    }

    /// Access the underlying registry directly.
    #[must_use]
    #[inline]
    pub fn registry(&self) -> &SecretRegistry {
        &self.0
    }
}

/// Extractor that yields the per-request [`ConfigRegistry`].
///
/// ```ignore
/// #[action]
/// pub async fn handler(config: Config) -> Result<Response, EdgeError> {
///     let bound = config.default().ok_or_else(|| EdgeError::internal(anyhow::anyhow!("no config")))?;
///     let greeting = bound.get("greeting").await?.unwrap_or_default();
///     // ...
/// }
/// ```
#[derive(Clone, Debug)]
pub struct Config(ConfigRegistry);

#[async_trait(?Send)]
impl FromRequest for Config {
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        // Hard-cutoff: see `impl FromRequest for Kv`. Adapter
        // dispatchers normalise legacy bare-handle inputs to
        // single-id `ConfigRegistry`s at the dispatch boundary.
        ctx.extensions()
            .get::<ConfigRegistry>()
            .cloned()
            .map(Config)
            .ok_or_else(|| {
                EdgeError::internal(anyhow::anyhow!(
                    "no config store configured -- check [stores.config] in edgezero.toml and platform bindings"
                ))
            })
    }
}

impl Config {
    /// Resolve the default [`BoundConfigStore`].
    #[must_use]
    #[inline]
    pub fn default(&self) -> Option<BoundConfigStore> {
        self.0.default().map(|binding| binding.handle)
    }

    /// Borrow the default binding (handle + resolved __KEY) without
    /// cloning. Used by the typed `AppConfig<C>` extractor.
    #[must_use]
    #[inline]
    pub fn default_binding(&self) -> Option<&ConfigStoreBinding> {
        self.0.default_ref()
    }

    /// Resolve the [`BoundConfigStore`] for `id`. Strict lookup — unknown ids
    /// yield `None`.
    #[must_use]
    #[inline]
    pub fn named(&self, id: &str) -> Option<BoundConfigStore> {
        self.0.named(id).map(|binding| binding.handle)
    }

    /// Borrow a binding by id.
    #[must_use]
    #[inline]
    pub fn named_binding(&self, id: &str) -> Option<&ConfigStoreBinding> {
        self.0.named_ref(id)
    }

    /// Access the underlying registry directly.
    #[must_use]
    #[inline]
    pub fn registry(&self) -> &ConfigRegistry {
        &self.0
    }
}

// removed the private `single_id_registry` helper that
// the Kv/Config/Secrets extractors used to synthesise a one-id
// registry from a legacy bare handle. The equivalent normalisation
// now happens at each adapter's dispatch boundary via
// `StoreRegistry::single_id`, so this fallback is no longer
// reachable from the extractor path.

// ---------------------------------------------------------------------------
// AppConfig<C> — typed app-config extractor (spec 3.3, 3.3.3, 4.3)
// ---------------------------------------------------------------------------

/// Typed app-config extractor. See spec 3.3.3 + 4.3.
///
/// ```ignore
/// #[action]
/// pub async fn handler(AppConfig(cfg): AppConfig<MyConfig>) -> Result<Response, EdgeError> {
///     // cfg.api_token is the RESOLVED secret value, not the key name.
///     Ok(text(cfg.greeting))
/// }
/// ```
#[derive(Debug)]
pub struct AppConfig<C>(pub C);

#[async_trait(?Send)]
impl<C> FromRequest for AppConfig<C>
where
    C: DeserializeOwned + AppConfigMeta + Validate + Send + 'static,
{
    #[inline]
    async fn from_request(ctx: &RequestContext) -> Result<Self, EdgeError> {
        let binding = ctx.config_store_default_binding().ok_or_else(|| {
            EdgeError::store_extraction(
                StoreExtractionReason::MissingRegistry,
                "no default config store registered; check [stores.config] in edgezero.toml",
                None,
            )
        })?;
        Self::from_binding(
            binding,
            None,
            ctx.extensions().get::<SecretRegistry>(),
            ctx.config_extraction_limits(),
            ctx.monotonic_clock(),
        )
        .await
        .map(AppConfig)
    }
}

impl<C> AppConfig<C>
where
    C: DeserializeOwned + AppConfigMeta + Validate + Send + 'static,
{
    /// Loads one application-selected binding without a request or route dispatch.
    ///
    /// Uses the same limits, envelope checks, secret resolution, validation and
    /// error categories as request extraction. `None` selects the binding's default
    /// key. This does not cache config or infer required application schemas.
    ///
    /// # Errors
    /// Returns a typed store-extraction error for backend, budget, envelope,
    /// secret or schema failures. Native startup must classify errors before logging.
    #[inline]
    pub async fn from_binding(
        binding: &ConfigStoreBinding,
        key: Option<&str>,
        secrets: Option<&SecretRegistry>,
        limits: ConfigExtractionLimits,
        clock: MonotonicClock,
    ) -> Result<C, EdgeError> {
        extract_from_handle::<C>(
            &binding.handle,
            key.unwrap_or(&binding.default_key),
            secrets,
            limits,
            clock,
        )
        .await
    }

    /// Read the typed config from a NON-default config store.
    /// `key = None` falls back to that store's `binding.default_key`.
    /// Returns the inner `C` directly per spec 6.2.1.
    ///
    /// # Errors
    /// See `extract_from_handle`.
    #[inline]
    pub async fn from_store(
        ctx: &RequestContext,
        store_id: &str,
        key: Option<&str>,
    ) -> Result<C, EdgeError> {
        let binding = ctx.config_store_binding(store_id).ok_or_else(|| {
            EdgeError::store_extraction(
                StoreExtractionReason::UnknownStore,
                "no config store is registered for the requested id",
                None,
            )
        })?;
        Self::from_binding(
            binding,
            key,
            ctx.extensions().get::<SecretRegistry>(),
            ctx.config_extraction_limits(),
            ctx.monotonic_clock(),
        )
        .await
    }

    /// Read the typed config from the default store under an
    /// EXPLICIT key (instead of the binding's `default_key`).
    /// Returns the inner `C` directly per spec 6.2 — handlers
    /// usually destructure the `FromRequest` extractor; the inherent
    /// methods exist for call sites that need a different key or
    /// store and prefer the bare `C` over wrapping/unwrapping.
    ///
    /// # Errors
    /// See `extract_from_handle`.
    #[inline]
    pub async fn named(ctx: &RequestContext, key: &str) -> Result<C, EdgeError> {
        let binding = ctx.config_store_default_binding().ok_or_else(|| {
            EdgeError::store_extraction(
                StoreExtractionReason::MissingRegistry,
                "no default config store registered; check [stores.config] in edgezero.toml",
                None,
            )
        })?;
        Self::from_binding(
            binding,
            Some(key),
            ctx.extensions().get::<SecretRegistry>(),
            ctx.config_extraction_limits(),
            ctx.monotonic_clock(),
        )
        .await
    }
}

/// Extraction-scoped accounting. One instance is created for each public
/// `AppConfig` call and shared by the root blob and all secret reads.
struct ConfigExtractionBudget {
    clock: MonotonicClock,
    deadline: Deadline,
    max_blob_bytes: u64,
    max_json_depth: u32,
    max_json_nodes: u32,
    max_secret_bytes: u64,
    remaining_backend_bytes: u64,
    remaining_total_bytes: u64,
}

impl ConfigExtractionBudget {
    fn accept_read(
        &mut self,
        backend_bytes: u64,
        value_length: Option<usize>,
        max_value_bytes: u64,
    ) -> Result<(), EdgeError> {
        self.check_deadline()?;

        let converted_value_bytes = value_length
            .map(u64::try_from)
            .transpose()
            .map_err(|_length_error| backend_contract_error())?;
        if backend_bytes > self.remaining_backend_bytes
            || converted_value_bytes
                .is_some_and(|bytes| bytes > max_value_bytes || backend_bytes < bytes)
        {
            return Err(backend_contract_error());
        }

        self.remaining_backend_bytes = self
            .remaining_backend_bytes
            .checked_sub(backend_bytes)
            .ok_or_else(backend_contract_error)?;
        if let Some(retained_bytes) = converted_value_bytes {
            self.remaining_total_bytes = self
                .remaining_total_bytes
                .checked_sub(retained_bytes)
                .ok_or_else(|| {
                    store_extraction_error(
                        StoreExtractionReason::ValueTooLarge,
                        "typed app-config extraction exceeded its cumulative byte limit",
                        None,
                    )
                })?;
        }
        Ok(())
    }

    fn check_deadline(&self) -> Result<(), EdgeError> {
        if self.deadline.is_expired_at(self.clock.now()) {
            return Err(store_extraction_error(
                StoreExtractionReason::DeadlineExceeded,
                "typed app-config extraction deadline exceeded",
                None,
            ));
        }
        Ok(())
    }

    fn clock(&self) -> &MonotonicClock {
        &self.clock
    }

    fn deadline(&self) -> Deadline {
        self.deadline
    }

    fn max_blob_bytes(&self) -> u64 {
        self.max_blob_bytes
    }

    fn max_secret_bytes(&self) -> u64 {
        self.max_secret_bytes
    }

    fn remaining_backend_bytes(&self) -> u64 {
        self.remaining_backend_bytes
    }

    fn start(
        configured_limits: ConfigExtractionLimits,
        clock: MonotonicClock,
    ) -> Result<Self, EdgeError> {
        let validated_limits = configured_limits.validate()?;
        let started_at = clock.now();
        let deadline = started_at
            .checked_add(validated_limits.timeout)
            .ok_or_else(|| {
                EdgeError::store_extraction(
                    StoreExtractionReason::BackendFailure,
                    "config extraction deadline could not be represented",
                    None,
                )
            })?;
        Ok(Self {
            clock,
            deadline: Deadline::at_instant(deadline),
            max_blob_bytes: validated_limits.max_blob_bytes,
            max_json_depth: validated_limits.max_json_depth,
            max_json_nodes: validated_limits.max_json_nodes,
            max_secret_bytes: validated_limits.max_secret_bytes,
            remaining_backend_bytes: validated_limits.max_backend_bytes,
            remaining_total_bytes: validated_limits.max_total_bytes,
        })
    }
}

struct JsonStructureBudget {
    exceeded: bool,
    max_depth: u32,
    max_nodes: u32,
    nodes: u32,
}

struct JsonStructureSeed<'budget> {
    budget: &'budget mut JsonStructureBudget,
    depth: u32,
}

impl<'de> DeserializeSeed<'de> for JsonStructureSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: de::Deserializer<'de>,
    {
        if self.depth > self.budget.max_depth || self.budget.nodes >= self.budget.max_nodes {
            self.budget.exceeded = true;
            return Err(de::Error::custom("config JSON structure limit exceeded"));
        }
        self.budget.nodes = self.budget.nodes.saturating_add(1);
        deserializer.deserialize_any(JsonStructureVisitor {
            budget: self.budget,
            depth: self.depth,
        })
    }
}

struct JsonStructureVisitor<'budget> {
    budget: &'budget mut JsonStructureBudget,
    depth: u32,
}

#[expect(
    clippy::missing_trait_methods,
    reason = "serde_json only calls the JSON value visitor methods implemented below"
)]
impl<'de> Visitor<'de> for JsonStructureVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, _value: bool) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_f64<E>(self, _value: f64) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_i64<E>(self, _value: i64) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<(), A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_key::<IgnoredAny>()?.is_some() {
            map.next_value_seed(JsonStructureSeed {
                budget: self.budget,
                depth: self.depth.saturating_add(1),
            })?;
        }
        Ok(())
    }

    fn visit_none<E>(self) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq
            .next_element_seed(JsonStructureSeed {
                budget: self.budget,
                depth: self.depth.saturating_add(1),
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_str<E>(self, _value: &str) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_string<E>(self, _value: String) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_u64<E>(self, _value: u64) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E>
    where
        E: de::Error,
    {
        Ok(())
    }
}

fn backend_contract_error() -> EdgeError {
    store_extraction_error(
        StoreExtractionReason::BackendFailure,
        "a store backend violated the bounded-read contract",
        None,
    )
}

fn store_extraction_error(
    reason: StoreExtractionReason,
    message: impl Into<String>,
    field_path: Option<String>,
) -> EdgeError {
    EdgeError::store_extraction(reason, message, field_path)
}

fn check_json_structure(raw: &str, max_depth: u32, max_nodes: u32) -> Result<(), EdgeError> {
    let mut budget = JsonStructureBudget {
        exceeded: false,
        max_depth,
        max_nodes,
        nodes: 0,
    };
    let mut deserializer = serde_json::Deserializer::from_str(raw);
    let result = JsonStructureSeed {
        budget: &mut budget,
        depth: 1,
    }
    .deserialize(&mut deserializer)
    .and_then(|()| deserializer.end());
    match result {
        Ok(()) => Ok(()),
        Err(_) if budget.exceeded => Err(store_extraction_error(
            StoreExtractionReason::StructuralLimit,
            "typed app-config blob exceeded its JSON structure limit",
            None,
        )),
        Err(_) => Err(store_extraction_error(
            StoreExtractionReason::MalformedEnvelope,
            "typed app-config blob is not a valid envelope (details redacted)",
            None,
        )),
    }
}

/// A redacted reason when `raw` is a NEWER format this build must not apply, or
/// `None` when it is not (that stays ordinary corruption).
///
/// A cheap, schema-agnostic pre-check that parses only as a generic JSON object,
/// so it catches a newer format even when the value no longer deserializes as the
/// exact v1 [`BlobEnvelope`]. It is future when EITHER:
/// - it carries an `edgezero_kind` field. A v1 `BlobEnvelope` never has one;
///   serde silently ignores the unknown field, so without this a v1-shaped
///   envelope tagged `edgezero_kind: "new_format"` would deserialize and apply on
///   non-Fastly runtimes (the generic push already refuses that exact value); or
/// - it carries a `version` field present but NOT 1.
///
/// The reason names only the integer version or the field name — never a value,
/// so it is safe to surface in the (HTTP-visible) remediation message.
fn future_format_reason(raw: &str) -> Option<String> {
    use crate::blob_envelope::ENVELOPE_VERSION_V1;
    let serde_json::Value::Object(obj) = serde_json::from_str::<serde_json::Value>(raw).ok()?
    else {
        return None;
    };
    if obj.contains_key("edgezero_kind") {
        return Some("an unrecognised `edgezero_kind` discriminator".to_owned());
    }
    // A `version` PRESENT but not EXACTLY integer 1 is a newer format. `as_u64()`
    // alone fails open on `"2"`, `-1`, `2.5`, or `1.0`. A non-integer version is
    // value-controlled, so it is NOT echoed -- only a plain integer is named.
    match obj.get("version") {
        Some(version) if version.as_u64() != Some(u64::from(ENVELOPE_VERSION_V1)) => {
            Some(match version.as_u64() {
                Some(number) => format!("envelope version {number}"),
                None => "an unrecognised envelope version".to_owned(),
            })
        }
        _ => None,
    }
}

/// Shared body: fetch + envelope + sha + secret walk + deserialise + validate.
///
/// The `FromRequest` impl and the `named`/`from_store` inherent methods all
/// delegate here so there is one implementation path.
///
/// # Errors
///
/// Returns [`EdgeError::StoreExtraction`] with the stable reason corresponding
/// to store, envelope, secret, or schema failure.
async fn extract_from_handle<C>(
    handle: &ConfigStoreHandle,
    key: &str,
    secrets: Option<&SecretRegistry>,
    limits: ConfigExtractionLimits,
    clock: MonotonicClock,
) -> Result<C, EdgeError>
where
    C: DeserializeOwned + AppConfigMeta + Validate + Send + 'static,
{
    let mut budget = ConfigExtractionBudget::start(limits, clock)?;
    let read = handle
        .get_bounded(
            key,
            budget.clock(),
            budget.deadline(),
            budget.remaining_backend_bytes(),
            budget.max_blob_bytes(),
        )
        .await
        .map_err(|store_error| map_config_store_error(&store_error))?;
    budget.accept_read(
        read.backend_bytes,
        read.value.as_ref().map(|value| value.len()),
        budget.max_blob_bytes(),
    )?;
    let raw = read.value.ok_or_else(|| {
        store_extraction_error(
            StoreExtractionReason::MissingBlob,
            format!(
                "missing typed app-config blob at key `{key}`; run `<app-cli> config push` for this deploy"
            ),
            None,
        )
    })?;

    // Neither parsing nor verification diagnostics may echo stored values.
    let parsed = (|| {
        check_json_structure(&raw, budget.max_json_depth, budget.max_json_nodes)?;
        if let Some(reason) = future_format_reason(&raw) {
            return Err(store_extraction_error(
                StoreExtractionReason::UnsupportedVersion,
                format!(
                    "typed app-config blob uses {reason}, which this build does not understand; redeploy this service with an updated build"
                ),
                None,
            ));
        }
        let envelope: BlobEnvelope = serde_json::from_str(&raw).map_err(|_err| {
            store_extraction_error(
                StoreExtractionReason::MalformedEnvelope,
                "typed app-config blob is not a valid envelope (details redacted)",
                None,
            )
        })?;
        envelope.verify().map_err(|err| match err {
            BlobEnvelopeError::UnknownVersion(version) => store_extraction_error(
                StoreExtractionReason::UnsupportedVersion,
                format!(
                    "typed app-config blob uses envelope version {version}, which this build does not understand; redeploy this service with an updated build"
                ),
                None,
            ),
            BlobEnvelopeError::ShaMismatch { .. } => store_extraction_error(
                StoreExtractionReason::IntegrityMismatch,
                "typed app-config blob failed its integrity check (details redacted)",
                None,
            ),
        })?;
        Ok::<_, EdgeError>(envelope.into_data())
    })();
    budget.check_deadline()?;
    let mut data = parsed?;
    drop(raw);

    let resolved = secret_walk::<C>(secrets, &mut budget, &mut data).await;
    budget.check_deadline()?;
    resolved?;

    let configured = (|| {
        let cfg: C = serde_path_to_error::deserialize(data.into_deserializer())
            .map_err(|serde_error| EdgeError::store_deserialization_from_serde(&serde_error))?;
        cfg.validate().map_err(|err| {
            EdgeError::config_validation(ValidationReport::from_errors(
                &err,
                C::validation_diagnostics(),
            ))
        })?;
        Ok::<_, EdgeError>(cfg)
    })();
    budget.check_deadline()?;
    configured
}

fn map_config_store_error(err: &ConfigStoreError) -> EdgeError {
    match err {
        ConfigStoreError::DeadlineExceeded => store_extraction_error(
            StoreExtractionReason::DeadlineExceeded,
            "typed app-config store read deadline exceeded",
            None,
        ),
        ConfigStoreError::Internal { .. } => store_extraction_error(
            StoreExtractionReason::BackendFailure,
            "typed app-config store read failed (details redacted)",
            None,
        ),
        ConfigStoreError::InvalidKey { .. } => store_extraction_error(
            StoreExtractionReason::InvalidKey,
            "typed app-config store rejected the requested key (details redacted)",
            None,
        ),
        ConfigStoreError::Unavailable { .. } => store_extraction_error(
            StoreExtractionReason::BackendUnavailable,
            "typed app-config store is unavailable",
            None,
        ),
        ConfigStoreError::ValueTooLarge => store_extraction_error(
            StoreExtractionReason::ValueTooLarge,
            "typed app-config store value exceeded its read limit",
            None,
        ),
    }
}

/// Walk `C::secret_fields()` and replace each `#[secret]` key NAME in `data`
/// with the resolved secret VALUE from the appropriate secret store.
///
/// `StoreRef` fields are skipped — their value is a store id, not a key.
async fn secret_walk<C>(
    secrets: Option<&SecretRegistry>,
    budget: &mut ConfigExtractionBudget,
    data: &mut serde_json::Value,
) -> Result<(), EdgeError>
where
    C: AppConfigMeta,
{
    for field in C::secret_fields() {
        // `StoreRef` holds a store id, not a secret key — skip it here (no
        // descent, no resolution). Its value is consumed by a sibling
        // `KeyInNamedStore` leaf, and it's validated at push time.
        if matches!(field.kind, SecretKind::StoreRef) {
            continue;
        }
        resolve_secret_field(secrets, budget, data, &field, &field.path, String::new()).await?;
    }
    Ok(())
}

/// Recursively descend `remaining` path segments from `node`, resolving the
/// secret leaf(s). `rendered` is the dotted path so far (with concrete `[n]`
/// indices) for error hints.
fn resolve_secret_field<'walk>(
    secrets: Option<&'walk SecretRegistry>,
    budget: &'walk mut ConfigExtractionBudget,
    node: &'walk mut serde_json::Value,
    field: &'walk SecretField,
    remaining: &'walk [SecretPathSegment],
    rendered: String,
) -> Pin<Box<dyn Future<Output = Result<(), EdgeError>> + 'walk>> {
    Box::pin(async move {
        match remaining.split_first() {
            // Leaf reached: `node` is the PARENT object; the last field is the key.
            Some((SecretPathSegment::Field(name), [])) => {
                resolve_leaf(secrets, budget, node, field, name.as_ref(), &rendered).await
            }
            Some((SecretPathSegment::OptionalField(name), [])) => {
                if node.as_object().is_some_and(|parent| {
                    matches!(
                        parent.get(name.as_ref()),
                        None | Some(serde_json::Value::Null)
                    )
                }) {
                    return Ok(());
                }
                resolve_leaf(secrets, budget, node, field, name.as_ref(), &rendered).await
            }
            // Required intermediates still reject stale blobs. Optional
            // intermediates are represented explicitly below rather than by the
            // leaf's `field.optional` flag.
            Some((SecretPathSegment::Field(name), rest)) => {
                let next_rendered = join_field(&rendered, name.as_ref());
                match node.get_mut(name.as_ref()) {
                    None | Some(serde_json::Value::Null) => Err(store_extraction_error(
                        StoreExtractionReason::Deserialization,
                        format!("missing or null value at `{next_rendered}`"),
                        Some(next_rendered),
                    )),
                    Some(child) => {
                        resolve_secret_field(secrets, budget, child, field, rest, next_rendered)
                            .await
                    }
                }
            }
            Some((SecretPathSegment::OptionalField(name), rest)) => {
                let Some(parent) = node.as_object_mut() else {
                    return Err(store_extraction_error(
                        StoreExtractionReason::Deserialization,
                        format!("expected an object at `{rendered}`"),
                        Some(rendered),
                    ));
                };
                let next_rendered = join_field(&rendered, name.as_ref());
                match parent.get_mut(name.as_ref()) {
                    None | Some(serde_json::Value::Null) => Ok(()),
                    Some(child) => {
                        resolve_secret_field(secrets, budget, child, field, rest, next_rendered)
                            .await
                    }
                }
            }
            // Iterate every array element. The array itself is a required
            // intermediate unless its containing field was optional above.
            Some((SecretPathSegment::ArrayEach, rest)) => {
                let Some(items) = node.as_array_mut() else {
                    return Err(store_extraction_error(
                        StoreExtractionReason::Deserialization,
                        format!("expected an array at `{rendered}`"),
                        Some(rendered),
                    ));
                };
                for (idx, item) in items.iter_mut().enumerate() {
                    let indexed = format!("{rendered}[{idx}]");
                    resolve_secret_field(secrets, budget, item, field, rest, indexed).await?;
                }
                Ok(())
            }
            None => Ok(()),
        }
    })
}

fn join_field(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

/// Resolve one leaf: `parent` is the innermost containing object; `key` is the
/// secret field name; `store_ref_field` (for `KeyInNamedStore`) is a sibling
/// within `parent`.
async fn resolve_leaf(
    secrets: Option<&SecretRegistry>,
    budget: &mut ConfigExtractionBudget,
    parent: &mut serde_json::Value,
    field: &SecretField,
    key: &str,
    rendered_parent: &str,
) -> Result<(), EdgeError> {
    // `StoreRef` is filtered out in `secret_walk` before any descent, so it
    // never reaches here. Traversal handles optional intermediates; once a leaf
    // is reached, its present parent must be an object and only the leaf key
    // below honors `field.optional`.
    let leaf_path = join_field(rendered_parent, key);

    let Some(parent_obj) = parent.as_object_mut() else {
        return Err(store_extraction_error(
            StoreExtractionReason::Deserialization,
            format!("expected an object containing `{key}` at `{rendered_parent}`"),
            Some(leaf_path),
        ));
    };

    let key_name = match parent_obj.get(key) {
        Some(serde_json::Value::String(name)) => name.clone(),
        // An optional secret is absent when the key is MISSING *or* serialized
        // as JSON `null`. serde emits `Option::None` as `null` (and `#[secret]`
        // bans `skip_serializing_if`, so the key is never omitted), so both
        // cases must skip — not just the missing-key case.
        None | Some(serde_json::Value::Null) if field.optional => return Ok(()),
        _ => {
            return Err(store_extraction_error(
                StoreExtractionReason::Deserialization,
                format!("missing or non-string value at `{leaf_path}`"),
                Some(leaf_path),
            ));
        }
    };

    let (bound, resolved_store_id) = match field.kind {
        SecretKind::KeyInDefault => {
            let bound = secrets.and_then(SecretRegistry::default).ok_or_else(|| {
                store_extraction_error(
                    StoreExtractionReason::MissingRegistry,
                    format!(
                        "secret field `{leaf_path}` has kind KeyInDefault but no default secret \
                         store is registered"
                    ),
                    Some(leaf_path.clone()),
                )
            })?;
            let id = bound.store_name().to_owned();
            (bound, id)
        }
        SecretKind::StoreRef => return Ok(()),
        SecretKind::KeyInNamedStore { store_ref_field } => {
            let store_id_str = parent_obj
                .get(store_ref_field)
                .and_then(|val| val.as_str())
                .ok_or_else(|| {
                    store_extraction_error(
                        StoreExtractionReason::Deserialization,
                        format!(
                            "missing store_ref `{store_ref_field}` for secret field `{leaf_path}`"
                        ),
                        Some(leaf_path.clone()),
                    )
                })?
                .to_owned();
            let bound = secrets
                .and_then(|registry| registry.named(&store_id_str))
                .ok_or_else(|| {
                    // `store_id_str` is the blob's store_ref VALUE — config data that
                    // may be sensitive — and this message reaches the HTTP body. Name
                    // the field, not the stored id.
                    store_extraction_error(
                        StoreExtractionReason::UnknownStore,
                        format!(
                            "secret field `{leaf_path}` names a store_ref that is not declared in \
                             [stores.secrets] (id redacted)"
                        ),
                        Some(leaf_path.clone()),
                    )
                })?;
            (bound, store_id_str)
        }
    };

    let read = bound
        .get_bytes_bounded(
            &key_name,
            budget.clock(),
            budget.deadline(),
            budget.remaining_backend_bytes(),
            budget.max_secret_bytes(),
        )
        .await
        .map_err(|err| map_secret_error(err, &leaf_path, &resolved_store_id, &key_name))?;
    budget.accept_read(
        read.backend_bytes,
        read.value.as_ref().map(bytes::Bytes::len),
        budget.max_secret_bytes(),
    )?;
    let secret_bytes = read.value.ok_or_else(|| {
        store_extraction_error(
            StoreExtractionReason::MissingSecret,
            format!(
                "the secret referenced by `{leaf_path}` was not found in its store (identifier redacted)"
            ),
            Some(leaf_path.clone()),
        )
    })?;
    let secret = String::from_utf8(secret_bytes.to_vec()).map_err(|_utf8_error| {
        store_extraction_error(
            StoreExtractionReason::InvalidSecretValue,
            format!("secret for field `{leaf_path}` is not valid UTF-8"),
            Some(leaf_path.clone()),
        )
    })?;
    parent_obj.insert(key.to_owned(), serde_json::Value::String(secret));
    Ok(())
}

fn map_secret_error(
    err: SecretError,
    field_name: &str,
    // The stored key name, the store id, and the provider's message/source are
    // deliberately UNUSED in the messages below: they are blob- or
    // provider-controlled strings that may reveal the secret or infrastructure,
    // and these messages reach the HTTP body / logs. Every branch names only the
    // offending FIELD (schema, safe). Kept in the signature so the redaction is
    // visible at the one place these values could have been formatted.
    _store_id: &str,
    _key_name: &str,
) -> EdgeError {
    match err {
        SecretError::DeadlineExceeded => EdgeError::store_extraction(
            StoreExtractionReason::DeadlineExceeded,
            format!("secret resolution for `{field_name}` exceeded its deadline"),
            Some(field_name.to_owned()),
        ),
        SecretError::Internal(_source) => EdgeError::store_extraction(
            StoreExtractionReason::BackendFailure,
            format!("secret resolution for `{field_name}` failed (details redacted)"),
            Some(field_name.to_owned()),
        ),
        SecretError::NotFound { .. } => EdgeError::store_extraction(
            StoreExtractionReason::MissingSecret,
            format!(
                "the secret referenced by `{field_name}` was not found in its store (identifier redacted)"
            ),
            Some(field_name.to_owned()),
        ),
        SecretError::Unavailable => EdgeError::store_extraction(
            StoreExtractionReason::SecretBackendUnavailable,
            format!("the secret store for `{field_name}` is unreachable"),
            Some(field_name.to_owned()),
        ),
        SecretError::Validation(_msg) => EdgeError::store_extraction(
            StoreExtractionReason::InvalidSecretKey,
            format!(
                "the secret referenced by `{field_name}` was rejected by its store (details redacted)"
            ),
            Some(field_name.to_owned()),
        ),
        SecretError::ValueTooLarge => EdgeError::store_extraction(
            StoreExtractionReason::ValueTooLarge,
            format!("the secret referenced by `{field_name}` exceeds its configured byte limit"),
            Some(field_name.to_owned()),
        ),
    }
}

/// Names the first violating field and its failing rule, never the rejected value: the message
/// reaches the 422 body and the request log, and the validator's own `Display` echoes the value.
pub(crate) fn validation_failure(errors: &validator::ValidationErrors) -> EdgeError {
    match first_violation(errors) {
        Some((field, rule)) => {
            EdgeError::validation(format!("{field}: failed `{rule}` validation"))
        }
        None => EdgeError::validation("request failed validation"),
    }
}

/// Walk `errors` recursively and return the first violating field's DOTTED
/// PATH (e.g. `"service.timeout_ms"` for a nested failure) with its first rule code.
///
/// Keys are sorted for determinism across runs — required for the 6.3.1
/// contract test. An earlier draft only looked at top-level keys,
/// collapsing nested paths like `service.timeout_ms` to `"service"`.
fn first_violation(errors: &validator::ValidationErrors) -> Option<(String, String)> {
    fn walk(
        errors: &validator::ValidationErrors,
        prefix: &str,
        out: &mut Option<(String, String)>,
    ) {
        if out.is_some() {
            return;
        }
        // Validator 0.20 stores keys as `Cow<'static, str>`.
        // `.as_ref()` gives `&str`; sort for determinism.
        let mut keys: Vec<&str> = errors.errors().keys().map(AsRef::as_ref).collect();
        keys.sort_unstable();
        for key in keys {
            let path = if prefix.is_empty() {
                key.to_owned()
            } else {
                format!("{prefix}.{key}")
            };
            match errors.errors().get(key) {
                Some(validator::ValidationErrorsKind::Field(field_errors)) => {
                    let rule = field_errors
                        .first()
                        .map_or_else(|| "unknown".to_owned(), |error| error.code.to_string());
                    *out = Some((path, rule));
                    return;
                }
                Some(validator::ValidationErrorsKind::Struct(inner)) => {
                    walk(inner, &path, out);
                    if out.is_some() {
                        return;
                    }
                }
                Some(validator::ValidationErrorsKind::List(items)) => {
                    // BTreeMap<usize, Box<ValidationErrors>>; iterate
                    // in index order for determinism.
                    let mut indices: Vec<usize> = items.keys().copied().collect();
                    indices.sort_unstable();
                    for idx in indices {
                        if let Some(inner) = items.get(&idx) {
                            let indexed = format!("{path}[{idx}]");
                            walk(inner, &indexed, out);
                            if out.is_some() {
                                return;
                            }
                        }
                    }
                }
                None => {}
            }
        }
    }
    let mut out: Option<(String, String)> = None;
    walk(errors, "", &mut out);
    out
}

/// Rejects a body whose Content-Type is not JSON with 415, before reading it.
/// A cross-site HTML form can send JSON-shaped bodies only as `text/plain`,
/// form or multipart types, all without a CORS preflight.
fn require_json_content_type(ctx: &RequestContext) -> Result<(), EdgeError> {
    if has_json_content_type(ctx.headers()) {
        Ok(())
    } else {
        Err(EdgeError::unsupported_media_type(
            "expected Content-Type application/json or application/*+json",
        ))
    }
}

#[cfg(test)]
#[expect(
    clippy::missing_trait_methods,
    reason = "fixtures exercise the default-empty diagnostic metadata contract"
)]
mod tests {
    use super::*;
    use crate::app_config::{AppConfigMeta, SecretField, SecretKind, SecretPathSegment};
    use crate::blob_envelope::BlobEnvelope;
    use crate::body::Body;
    use crate::config_store::{
        ConfigStore, ConfigStoreError, ConfigStoreHandle, ready_config_store_bounded_read,
    };
    use crate::context::{DEFAULT_INBOUND_JSON_BYTES, RequestContext};
    use crate::http::{HeaderValue, Method, StatusCode, request_builder};
    use crate::params::PathParams;
    use crate::secret_store::{InMemorySecretStore, NoopSecretStore, SecretHandle, SecretStore};
    use crate::store_registry::StoreRegistry;
    use crate::time::{MonotonicClock, MonotonicInstant};
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use validator::Validate;

    struct FixedConfigRead(Mutex<Option<Result<Option<crate::ConfigValue>, ConfigStoreError>>>);

    impl FixedConfigRead {
        fn one(result: Result<Option<crate::ConfigValue>, ConfigStoreError>) -> Self {
            Self(Mutex::new(Some(result)))
        }
    }

    #[async_trait(?Send)]
    impl ConfigStore for FixedConfigRead {
        async fn get(&self, _key: &str) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
            self.0
                .lock()
                .expect("fixture read")
                .take()
                .expect("only one config read")
        }

        ready_config_store_bounded_read!();
    }

    #[derive(Clone, Debug, PartialEq)]
    struct AppStateFixture {
        name: String,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct FormData {
        age: Option<u32>,
        username: String,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct PathPayload {
        id: String,
    }

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Payload {
        name: String,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct QueryParams {
        page: Option<u32>,
        #[serde(rename = "q")]
        query_term: Option<String>,
    }

    #[derive(Debug, Deserialize, Validate)]
    struct ValidatedFormData {
        #[validate(length(min = 3_u64))]
        username: String,
    }

    #[derive(Debug, Deserialize, Serialize, Validate)]
    struct ValidatedPayload {
        #[validate(length(min = 1_u64))]
        name: String,
    }

    #[derive(Debug, Deserialize, Validate)]
    struct ValidatedPathParams {
        #[validate(length(min = 1_u64, max = 10_u64))]
        id: String,
    }

    #[derive(Debug, Deserialize, Validate)]
    struct ValidatedQueryParams {
        #[validate(range(min = 1_u32, max = 100_u32))]
        page: u32,
    }

    // Fixture config type with no secret fields. Used by AppConfig<C> tests.
    #[derive(Debug, Deserialize, PartialEq, Serialize, Validate)]
    struct FixtureCfg {
        greeting: String,
        #[validate(range(min = 1_u32, max = 9999_u32))]
        timeout_ms: u32,
    }

    impl AppConfigMeta for FixtureCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![]
        }
    }

    // Fixture config type with one KeyInDefault secret field. Used by AppConfig<C> tests.
    // Fields are alphabetically ordered: api_token before greeting.
    #[derive(Debug, Deserialize, PartialEq, Validate)]
    struct SecretCfg {
        // Holds a key name pre-walk, resolved value post-walk.
        api_token: String,
        greeting: String,
    }

    impl AppConfigMeta for SecretCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                optional: false,
            }]
        }
    }

    // Array leaf: partners[*].api_key
    struct ArrayCfg;
    impl AppConfigMeta for ArrayCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                path: vec![
                    SecretPathSegment::Field(Cow::Borrowed("partners")),
                    SecretPathSegment::ArrayEach,
                    SecretPathSegment::Field(Cow::Borrowed("api_key")),
                ],
                optional: false,
            }]
        }
    }

    // Nested KeyInNamedStore: vaulted.token resolves against the store named by
    // its SIBLING vaulted.vault (the sibling-in-innermost-parent scoping rule).
    struct NamedStoreCfg;
    impl AppConfigMeta for NamedStoreCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInNamedStore {
                    store_ref_field: "vault",
                },
                path: vec![
                    SecretPathSegment::Field(Cow::Borrowed("vaulted")),
                    SecretPathSegment::Field(Cow::Borrowed("token")),
                ],
                optional: false,
            }]
        }
    }

    // Nested object leaf: integrations.datadome.server_side_key
    struct NestedCfg;
    impl AppConfigMeta for NestedCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                path: vec![
                    SecretPathSegment::Field(Cow::Borrowed("integrations")),
                    SecretPathSegment::Field(Cow::Borrowed("datadome")),
                    SecretPathSegment::Field(Cow::Borrowed("server_side_key")),
                ],
                optional: false,
            }]
        }
    }

    // Optional top-level leaf: maybe_key
    struct OptionalCfg;
    impl AppConfigMeta for OptionalCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                path: vec![SecretPathSegment::Field(Cow::Borrowed("maybe_key"))],
                optional: true,
            }]
        }
    }

    // Optional leaf behind one required and one optional intermediate:
    // integrations.datadome.webhook_key
    struct OptionalNestedCfg;
    impl AppConfigMeta for OptionalNestedCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                path: vec![
                    SecretPathSegment::Field(Cow::Borrowed("integrations")),
                    SecretPathSegment::OptionalField(Cow::Borrowed("datadome")),
                    SecretPathSegment::Field(Cow::Borrowed("webhook_key")),
                ],
                optional: true,
            }]
        }
    }

    // Optional terminal segment supplied by hand-written metadata:
    // integrations.webhook_key
    struct TerminalOptionalCfg;
    impl AppConfigMeta for TerminalOptionalCfg {
        fn secret_fields() -> Vec<SecretField> {
            vec![SecretField {
                kind: SecretKind::KeyInDefault,
                path: vec![
                    SecretPathSegment::Field(Cow::Borrowed("integrations")),
                    SecretPathSegment::OptionalField(Cow::Borrowed("webhook_key")),
                ],
                optional: false,
            }]
        }
    }

    fn ctx(body: Body, params: PathParams) -> RequestContext {
        let request = request_builder()
            .method(Method::POST)
            .uri("/test")
            .header("content-type", "application/json")
            .body(body)
            .expect("request");
        RequestContext::new(request, params)
    }

    fn ctx_with_form(body: &str) -> RequestContext {
        let request = request_builder()
            .method(Method::POST)
            .uri("/test")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body.to_owned()))
            .expect("request");
        RequestContext::new(request, PathParams::default())
    }

    fn ctx_with_query(query: &str) -> RequestContext {
        let uri = format!("/test?{query}");
        let request = request_builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        RequestContext::new(request, PathParams::default())
    }

    fn params(values: &[(&str, &str)]) -> PathParams {
        let map = values
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>();
        PathParams::new(map)
    }

    #[tokio::test]
    async fn body_extractors_preserve_overflow_category_at_every_boundary() {
        #[derive(Debug, Deserialize, Validate)]
        struct TinyPayload {
            n: u8,
        }

        for extractor in 0_u8..7 {
            let cap = match extractor {
                0 | 1 => DEFAULT_INBOUND_JSON_BYTES,
                3 | 4 => DEFAULT_INBOUND_FORM_BYTES,
                2 | 5 => 16,
                _ => 8,
            };
            for length in [cap - 1, cap, cap + 1] {
                let body = if extractor <= 2 || extractor == 6 {
                    let value = if extractor == 6 {
                        serde_json::json!({"n":1_u8})
                    } else {
                        serde_json::json!({"name":"demo"})
                    };
                    let mut bytes = serde_json::to_vec(&value).expect("JSON");
                    bytes.resize(length, b' ');
                    Body::from(bytes)
                } else {
                    Body::from(format!("username={}", "x".repeat(length - 9)))
                };
                let ctx = ctx(body, PathParams::default());
                let result = match extractor {
                    0 => Json::<Payload>::from_request(&ctx).await.map(|_| ()),
                    1 => ValidatedJson::<ValidatedPayload>::from_request(&ctx)
                        .await
                        .map(|_| ()),
                    2 => ValidatedJsonWithin::<ValidatedPayload, 16>::from_request(&ctx)
                        .await
                        .map(|_| ()),
                    3 => Form::<FormData>::from_request(&ctx).await.map(|_| ()),
                    4 => ValidatedForm::<ValidatedFormData>::from_request(&ctx)
                        .await
                        .map(|_| ()),
                    5 => ValidatedFormWithin::<ValidatedFormData, 16>::from_request(&ctx)
                        .await
                        .map(|_| ()),
                    _ => ValidatedJsonWithin::<TinyPayload, 8>::from_request(&ctx)
                        .await
                        .map(|value| assert_eq!(value.0.n, 1)),
                };
                if length > cap {
                    let error = result.expect_err("overflow");
                    assert_eq!(error.status(), StatusCode::PAYLOAD_TOO_LARGE);
                    assert_eq!(error.kind(), "payload_too_large");
                    assert_eq!(
                        error.request_body_overflow_origin(),
                        Some(crate::RequestBodyOverflowOrigin::Inbound)
                    );
                } else {
                    result.expect("within cap");
                }
            }
        }
    }

    #[tokio::test]
    async fn json_extractor_parses_payload_and_rejects_bad_json() {
        for (case, body, valid) in [
            (
                "typed body",
                Body::json(&Payload {
                    name: "demo".into(),
                })
                .expect("JSON fixture"),
                true,
            ),
            ("malformed", Body::from("not json"), false),
        ] {
            let request = ctx(body, PathParams::default());
            match (valid, Json::<Payload>::from_request(&request).await) {
                (true, Ok(mut payload)) => {
                    assert_eq!(payload.0.name, "demo", "{case}: extracted");
                    assert_eq!(payload.name, "demo", "{case}: deref");
                    payload.name = "changed".into();
                    assert_eq!(payload.name, "changed", "{case}: mutable deref");
                    assert_eq!(payload.into_inner().name, "changed", "{case}: into_inner");
                }
                (false, Err(err)) => {
                    assert_eq!(err.status(), StatusCode::BAD_REQUEST, "{case}: status");
                }
                _ => panic!("{case}: unexpected extractor result"),
            }
        }
    }

    #[tokio::test]
    async fn json_extractors_require_a_json_content_type() {
        let request = |content_type: Option<&str>| {
            let mut builder = request_builder().method(Method::POST).uri("/test");
            if let Some(value) = content_type {
                builder = builder.header("content-type", value);
            }
            let body = Body::json(&ValidatedPayload {
                name: "demo".into(),
            })
            .expect("json body");
            RequestContext::new(builder.body(body).expect("request"), PathParams::default())
        };
        for content_type in [
            None,
            Some("text/plain"),
            Some("application/x-www-form-urlencoded"),
            Some("multipart/form-data; boundary=x"),
            Some("text/json"),
        ] {
            for result in [
                Json::<Payload>::from_request(&request(content_type))
                    .await
                    .err(),
                ValidatedJson::<ValidatedPayload>::from_request(&request(content_type))
                    .await
                    .err(),
                ValidatedJsonWithin::<ValidatedPayload, 64>::from_request(&request(content_type))
                    .await
                    .err(),
            ] {
                let error = result.expect("415");
                assert_eq!(
                    error.status(),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{content_type:?}"
                );
                assert_eq!(error.kind(), "unsupported_media_type");
            }
            // Explicit callers of `json_within` keep accepting any Content-Type.
            let value: Payload = request(content_type)
                .json_within(64)
                .await
                .expect("json_within");
            assert_eq!(value.name, "demo");
        }
        for content_type in [
            "application/json; charset=utf-8",
            "application/merge-patch+json",
        ] {
            let payload = Json::<Payload>::from_request(&request(Some(content_type)))
                .await
                .expect("json");
            assert_eq!(payload.0.name, "demo");
        }
    }

    #[tokio::test]
    async fn path_extractor_reads_params() {
        let request = ctx(Body::empty(), params(&[("id", "7")]));
        let mut path = Path::<PathPayload>::from_request(&request)
            .await
            .expect("path");
        assert_eq!(path.0.id, "7");
        assert_eq!(path.id, "7");
        path.id = "changed".into();
        assert_eq!(path.id, "changed");
        assert_eq!(path.into_inner().id, "changed");
    }

    #[tokio::test]
    async fn headers_extractor_clones_request_headers() {
        let mut request = ctx(Body::empty(), PathParams::default());
        request
            .headers_mut()
            .insert("x-test", HeaderValue::from_static("value"));
        let mut headers = Headers::from_request(&request).await.expect("headers");
        assert_eq!(
            headers.get("x-test").and_then(|value| value.to_str().ok()),
            Some("value")
        );
        headers.insert("x-new", HeaderValue::from_static("value"));
        assert!(headers.get("x-new").is_some());
        assert!(!request.headers().contains_key("x-new"));
        assert!(headers.into_inner().get("x-test").is_some());
    }

    #[tokio::test]
    async fn query_extractor_parses_params() {
        for (case, uri, page, term) in [
            ("all fields", "/test?page=5&q=hello", Some(5), Some("hello")),
            ("no optional term", "/test?page=1", Some(1), None),
            ("no query", "/test", None, None),
        ] {
            let request = request_builder()
                .method(Method::GET)
                .uri(uri)
                .body(Body::empty())
                .expect(case);
            let context = RequestContext::new(request, PathParams::default());
            let mut query = Query::<QueryParams>::from_request(&context)
                .await
                .expect(case);
            assert_eq!(query.page, page, "{case}: page");
            assert_eq!(query.query_term.as_deref(), term, "{case}: term");
            query.page = Some(2);
            assert_eq!(query.page, Some(2), "{case}: mutable deref");
            assert_eq!(query.into_inner().page, Some(2), "{case}: into_inner");
        }
    }

    #[tokio::test]
    async fn validated_query_accepts_valid_params() {
        let request = ctx_with_query("page=50");
        let mut query = ValidatedQuery::<ValidatedQueryParams>::from_request(&request)
            .await
            .expect("query");
        assert_eq!(query.page, 50);
        query.page = 20;
        assert_eq!(query.page, 20);
        assert_eq!(query.into_inner().page, 20);
    }

    #[tokio::test]
    async fn form_extractor_parses_urlencoded_body() {
        for (case, input, username, age) in [
            ("full", "username=alice&age=30", "alice", Some(30)),
            ("no age", "username=bob", "bob", None),
        ] {
            let request = ctx_with_form(input);
            let mut form = Form::<FormData>::from_request(&request).await.expect(case);
            assert_eq!(form.username, username, "{case}: username");
            assert_eq!(form.age, age, "{case}: age");
            form.age = Some(31);
            assert_eq!(form.age, Some(31), "{case}: mutable deref");
            assert_eq!(form.into_inner().username, username, "{case}: into_inner");
        }
    }

    #[tokio::test]
    async fn validated_form_accepts_valid_data() {
        let request = ctx_with_form("username=alice");
        let mut form = ValidatedForm::<ValidatedFormData>::from_request(&request)
            .await
            .expect("form");
        assert_eq!(form.username, "alice");
        form.username = "changed".into();
        assert_eq!(form.username, "changed");
        assert_eq!(form.into_inner().username, "changed");
    }

    #[tokio::test]
    async fn validation_errors_name_the_field_and_rule_without_the_rejected_value() {
        let form = || ctx_with_form("username=zq");
        let json = || {
            let body = Body::json(&ValidatedPayload {
                name: String::new(),
            })
            .expect("json");
            ctx(body, PathParams::default())
        };
        for (result, expected, rejected) in [
            (
                ValidatedFormWithin::<ValidatedFormData, 64>::from_request(&form())
                    .await
                    .err(),
                "username: failed `length` validation",
                "zq",
            ),
            (
                ValidatedForm::<ValidatedFormData>::from_request(&form())
                    .await
                    .err(),
                "username: failed `length` validation",
                "zq",
            ),
            (
                ValidatedQuery::<ValidatedQueryParams>::from_request(&ctx_with_query("page=200"))
                    .await
                    .err(),
                "page: failed `range` validation",
                "200",
            ),
            (
                ValidatedPath::<ValidatedPathParams>::from_request(&ctx(
                    Body::empty(),
                    params(&[("id", "this-id-is-way-too-long")]),
                ))
                .await
                .err(),
                "id: failed `length` validation",
                "this-id-is-way-too-long",
            ),
            (
                ValidatedJson::<ValidatedPayload>::from_request(&json())
                    .await
                    .err(),
                "name: failed `length` validation",
                "\"\"",
            ),
            (
                ValidatedJsonWithin::<ValidatedPayload, 64>::from_request(&json())
                    .await
                    .err(),
                "name: failed `length` validation",
                "\"\"",
            ),
        ] {
            let error = result.expect("validation error");
            assert_eq!(error.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error.message(), expected);
            assert!(!error.message().contains(rejected));
            assert!(!error.to_string().contains(rejected));
        }
    }

    #[tokio::test]
    async fn validated_path_accepts_valid_params() {
        let request = ctx(Body::empty(), params(&[("id", "abc123")]));
        let mut path = ValidatedPath::<ValidatedPathParams>::from_request(&request)
            .await
            .expect("path");
        assert_eq!(path.id, "abc123");
        path.id = "new".into();
        assert_eq!(path.id, "new");
        assert_eq!(path.into_inner().id, "new");
    }

    #[test]
    fn validated_json_deref_and_into_inner() {
        let mut json = ValidatedJson(ValidatedPayload {
            name: "test".into(),
        });
        assert_eq!(json.name, "test");
        json.name = "new".into();
        assert_eq!(json.name, "new");
        assert_eq!(json.into_inner().name, "new");
    }

    // Host extractor tests
    #[tokio::test]
    async fn host_extractor_ignores_forwarded_host_and_defaults_when_missing() {
        for (case, direct, forwarded, expected) in [
            ("host only", Some("example.com"), None, "example.com"),
            (
                "forwarded host ignored",
                Some("internal.local"),
                Some("example.com"),
                "internal.local",
            ),
            ("no headers", None, None, "localhost"),
        ] {
            let mut request = ctx(Body::empty(), PathParams::default());
            for (header, raw) in [("host", direct), ("x-forwarded-host", forwarded)] {
                if let Some(value) = raw {
                    request
                        .headers_mut()
                        .insert(header, HeaderValue::from_static(value));
                }
            }
            let host = Host::from_request(&request).await.expect(case);
            assert_eq!(host.0, expected, "{case}: host");
            assert_eq!(&*host, expected, "{case}: deref");
            assert_eq!(host.into_inner(), expected, "{case}: into_inner");
        }
    }

    #[tokio::test]
    async fn forwarded_host_extractor_prioritizes_checked_host_over_raw_headers() {
        use crate::ingress::CheckedHostSource;

        let checked = |authority: Option<&str>, source| {
            CheckedEffectiveHost::from_ingress(
                authority.map(|value| value.parse().expect("fixture authority")),
                source,
            )
        };
        for (case, direct, forwarded, ingress, expected) in [
            (
                "checked host",
                Some("direct.example"),
                Some("spoofed.example"),
                Some(checked(
                    Some("verified.example:8443"),
                    CheckedHostSource::TrustedForwarded,
                )),
                "verified.example:8443",
            ),
            (
                "checked unavailable",
                Some("direct.example"),
                Some("spoofed.example"),
                Some(checked(None, CheckedHostSource::Unavailable)),
                "localhost",
            ),
            (
                "raw forwarded host",
                Some("internal.local"),
                Some("example.com"),
                None,
                "example.com",
            ),
            (
                "raw direct host",
                Some("example.com"),
                None,
                None,
                "example.com",
            ),
            ("no headers", None, None, None, "localhost"),
        ] {
            let mut request = request_builder()
                .method(Method::GET)
                .uri("/test")
                .body(Body::empty())
                .expect(case);
            for (header, raw) in [("host", direct), ("x-forwarded-host", forwarded)] {
                if let Some(value) = raw {
                    request
                        .headers_mut()
                        .insert(header, HeaderValue::from_static(value));
                }
            }
            if let Some(checked_host) = ingress {
                request.extensions_mut().insert(checked_host);
            }
            let context = RequestContext::new(request, PathParams::default());
            let host = ForwardedHost::from_request(&context).await.expect(case);
            assert_eq!(host.0, expected, "{case}: host");
            assert_eq!(&*host, expected, "{case}: deref");
            assert_eq!(host.into_inner(), expected, "{case}: into_inner");
        }
    }

    // -- Kv / Secrets / Config extractors (registry-aware) -----------------

    #[tokio::test]
    async fn store_extractors_require_registries_not_legacy_handles() {
        use crate::key_value_store::{KvHandle, NoopKvStore};

        for (case, legacy) in [("no stores", false), ("legacy handles only", true)] {
            let mut context = ctx(Body::empty(), PathParams::default());
            if legacy {
                context
                    .extensions_mut()
                    .insert(KvHandle::new(Arc::new(NoopKvStore)));
                context
                    .extensions_mut()
                    .insert(SecretHandle::new(Arc::new(NoopSecretStore)));
                context
                    .extensions_mut()
                    .insert(ConfigStoreHandle::new(Arc::new(FixedConfigRead::one(Ok(
                        Some("legacy".into()),
                    )))));
            }
            let kv = Kv::from_request(&context).await.expect_err(case);
            assert_eq!(
                kv.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{case}: KV status"
            );
            assert!(
                kv.message().contains("no kv store configured"),
                "{case}: {kv:?}"
            );
            assert!(kv.message().contains("check [stores.kv]"), "{case}: {kv:?}");

            let secret = Secrets::from_request(&context).await.expect_err(case);
            assert_eq!(
                secret.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{case}: secret status"
            );
            assert!(
                secret.message().contains("no secret store configured"),
                "{case}: secret store message"
            );

            let config = Config::from_request(&context).await.expect_err(case);
            assert_eq!(
                config.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{case}: config status"
            );
            assert!(
                config.message().contains("no config store configured"),
                "{case}: {config:?}"
            );
            assert!(
                config.message().contains("check [stores.config]"),
                "{case}: {config:?}"
            );
        }
    }

    #[tokio::test]
    async fn kv_extractor_prefers_registry_over_legacy_handle() {
        use crate::key_value_store::{KvHandle, NoopKvStore};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let registry: KvRegistry = StoreRegistry::new(
            [
                ("sessions".to_owned(), KvHandle::new(Arc::new(NoopKvStore))),
                ("cache".to_owned(), KvHandle::new(Arc::new(NoopKvStore))),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
            "sessions".to_owned(),
        );

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/kv")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());
        let kv = Kv::from_request(&ctx)
            .await
            .expect("Kv extractor when registry present");
        assert!(kv.named("sessions").is_some());
        assert!(kv.named("cache").is_some());
        assert!(kv.named("unknown").is_none());
        assert_eq!(kv.registry().default_id(), "sessions");
    }

    #[tokio::test]
    async fn secrets_extractor_preserves_registry_per_id_platform_name() {
        use crate::secret_store::{NoopSecretStore, SecretHandle};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let handle = SecretHandle::new(Arc::new(NoopSecretStore));
        let by_id: BTreeMap<String, BoundSecretStore> = [
            (
                "primary".to_owned(),
                BoundSecretStore::new(handle.clone(), "primary-vault".to_owned()),
            ),
            (
                "analytics".to_owned(),
                BoundSecretStore::new(handle, "analytics-vault".to_owned()),
            ),
        ]
        .into_iter()
        .collect();
        let registry: SecretRegistry = StoreRegistry::new(by_id, "primary".to_owned());

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/secrets")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        let ctx = RequestContext::new(request, PathParams::default());

        let secrets = Secrets::from_request(&ctx)
            .await
            .expect("Secrets extractor when registry present");
        // The per-id binding survives the extractor — each named store
        // resolves to its own platform name.
        assert_eq!(
            secrets.named("primary").expect("primary").store_name(),
            "primary-vault"
        );
        assert_eq!(
            secrets.named("analytics").expect("analytics").store_name(),
            "analytics-vault"
        );
        assert_eq!(
            secrets.default().expect("default").store_name(),
            "primary-vault"
        );
        assert!(secrets.named("missing").is_none());
    }

    #[tokio::test]
    async fn config_extractor_resolves_from_registry() {
        use crate::config_store::{ConfigStore, ConfigStoreError, ConfigStoreHandle};
        use crate::store_registry::ConfigStoreBinding;
        use std::collections::BTreeMap;
        use std::sync::Arc;

        struct FixedStore(&'static str);
        #[async_trait(?Send)]
        impl ConfigStore for FixedStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(self.0.into()))
            }

            ready_config_store_bounded_read!();
        }

        let registry: ConfigRegistry = StoreRegistry::new(
            [
                (
                    "primary".to_owned(),
                    ConfigStoreBinding {
                        handle: ConfigStoreHandle::new(Arc::new(FixedStore("primary"))),
                        default_key: "app_config_staging".to_owned(),
                    },
                ),
                (
                    "analytics".to_owned(),
                    ConfigStoreBinding {
                        handle: ConfigStoreHandle::new(Arc::new(FixedStore("analytics"))),
                        default_key: "secondary_key".to_owned(),
                    },
                ),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
            "primary".to_owned(),
        );

        let mut request = request_builder()
            .method(Method::GET)
            .uri("/config")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);

        let ctx = RequestContext::new(request, PathParams::default());
        let config = Config::from_request(&ctx)
            .await
            .expect("Config extractor when registry present");
        let analytics = config.named("analytics").expect("analytics handle");
        assert_eq!(
            analytics.get("any").await.expect("config value"),
            Some(crate::ConfigValue::from("analytics"))
        );
        assert!(config.named("missing").is_none());
        assert!(config.default().is_some());
        assert_eq!(
            config
                .default_binding()
                .expect("default binding")
                .default_key,
            "app_config_staging"
        );
        assert_eq!(
            config
                .named_binding("analytics")
                .expect("named binding")
                .default_key,
            "secondary_key"
        );
        assert!(config.named_binding("undeclared").is_none());
    }

    // -- AppConfig<C> extractor tests ----------------------------------------

    // Build a RequestContext with a ConfigRegistry wired to `store`.
    fn ctx_with_config_store<S>(store: S, default_key: &str) -> RequestContext
    where
        S: ConfigStore + 'static,
    {
        let binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(store)),
            default_key: default_key.to_owned(),
        };
        let registry: ConfigRegistry = StoreRegistry::single_id("default".to_owned(), binding);
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/cfg")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        RequestContext::new(request, PathParams::default())
    }

    // Build a RequestContext with a ConfigRegistry AND a SecretRegistry.
    fn ctx_with_config_and_secrets<CS, SS>(
        config_store: CS,
        default_key: &str,
        secret_store: SS,
        secret_store_name: &str,
    ) -> RequestContext
    where
        CS: ConfigStore + 'static,
        SS: SecretStore + 'static,
    {
        let binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(config_store)),
            default_key: default_key.to_owned(),
        };
        let config_registry: ConfigRegistry =
            StoreRegistry::single_id("default".to_owned(), binding);
        let secret_handle = SecretHandle::new(Arc::new(secret_store));
        let bound_secret = BoundSecretStore::new(secret_handle, secret_store_name.to_owned());
        let secret_registry: SecretRegistry =
            StoreRegistry::single_id("default".to_owned(), bound_secret);
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/cfg")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(config_registry);
        request.extensions_mut().insert(secret_registry);
        RequestContext::new(request, PathParams::default())
    }

    // Helper: build a valid BlobEnvelope JSON string wrapping `data`.
    fn make_envelope(data: serde_json::Value) -> String {
        let envelope = BlobEnvelope::new(data, "2026-01-01T00:00:00Z".into());
        serde_json::to_string(&envelope).expect("serialise envelope")
    }

    async fn test_secret_walk<C>(
        ctx: &RequestContext,
        data: &mut serde_json::Value,
    ) -> Result<(), EdgeError>
    where
        C: AppConfigMeta,
    {
        let mut budget =
            ConfigExtractionBudget::start(ConfigExtractionLimits::default(), ctx.monotonic_clock())
                .expect("test budget");
        secret_walk::<C>(ctx.extensions().get::<SecretRegistry>(), &mut budget, data).await
    }

    #[test]
    fn config_extraction_budget_uses_the_request_clock() {
        let start = MonotonicInstant::now();
        let observed = Arc::new(Mutex::new(start));
        let clock_now = Arc::clone(&observed);
        let clock = MonotonicClock::new(move || *clock_now.lock().expect("clock lock"));
        let limits = ConfigExtractionLimits::default();
        let deadline = start.checked_add(limits.timeout).expect("deadline");
        let mut budget = ConfigExtractionBudget::start(limits, clock).expect("test budget");
        *observed.lock().expect("clock lock") = deadline;

        let error = budget
            .accept_read(0, Some(0), 1)
            .expect_err("injected clock reached deadline");

        assert!(matches!(
            error,
            EdgeError::StoreExtraction {
                reason: StoreExtractionReason::DeadlineExceeded,
                ..
            }
        ));

        let deadline_error = budget
            .check_deadline()
            .expect_err("CPU work also observes the same deadline");
        assert!(matches!(
            deadline_error,
            EdgeError::StoreExtraction {
                reason: StoreExtractionReason::DeadlineExceeded,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn app_config_extractor_happy_path() {
        struct FixedStore(String);
        #[async_trait(?Send)]
        impl ConfigStore for FixedStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(self.0.clone().into()))
            }

            ready_config_store_bounded_read!();
        }

        let data = serde_json::json!({ "greeting": "hello", "timeout_ms": 500_u32 });
        let blob = make_envelope(data);
        let ctx = ctx_with_config_store(FixedStore(blob), "the_key");
        let AppConfig(cfg) = AppConfig::<FixtureCfg>::from_request(&ctx)
            .await
            .expect("happy path");
        assert_eq!(cfg.greeting, "hello");
        assert_eq!(cfg.timeout_ms, 500);
    }

    #[tokio::test]
    async fn app_config_extractor_shares_deadline_and_budget_with_secret_reads() {
        use crate::ConfigValue;
        use crate::config_store::BoundedStoreRead;
        use crate::time::{Deadline, MonotonicInstant};
        use bytes::Bytes;
        use std::sync::Mutex;

        type Observation = (MonotonicInstant, u64, u64);

        struct RecordingConfigStore {
            blob: String,
            observed: Arc<Mutex<Vec<Observation>>>,
        }

        #[async_trait(?Send)]
        impl ConfigStore for RecordingConfigStore {
            async fn get(&self, _key: &str) -> Result<Option<ConfigValue>, ConfigStoreError> {
                panic!("typed extraction must not call unbounded config reads");
            }

            async fn get_bounded(
                &self,
                _key: &str,
                _clock: &MonotonicClock,
                deadline: Deadline,
                max_backend_bytes: u64,
                max_value_bytes: u64,
            ) -> Result<BoundedStoreRead<crate::ConfigValue>, ConfigStoreError> {
                self.observed.lock().expect("config observation").push((
                    deadline.instant(),
                    max_backend_bytes,
                    max_value_bytes,
                ));
                Ok(BoundedStoreRead {
                    backend_bytes: u64::try_from(self.blob.len()).expect("fixture length"),
                    value: Some(self.blob.clone().into()),
                })
            }
        }

        struct RecordingSecretStore {
            observed: Arc<Mutex<Vec<Observation>>>,
        }

        #[async_trait(?Send)]
        impl SecretStore for RecordingSecretStore {
            async fn get_bytes(
                &self,
                _store_name: &str,
                _key: &str,
            ) -> Result<Option<Bytes>, SecretError> {
                panic!("typed extraction must not call unbounded secret reads");
            }

            async fn get_bytes_bounded(
                &self,
                _store_name: &str,
                _key: &str,
                _clock: &MonotonicClock,
                deadline: Deadline,
                max_backend_bytes: u64,
                max_value_bytes: u64,
            ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
                self.observed.lock().expect("secret observation").push((
                    deadline.instant(),
                    max_backend_bytes,
                    max_value_bytes,
                ));
                Ok(BoundedStoreRead {
                    backend_bytes: 6,
                    value: Some(Bytes::from_static(b"secret")),
                })
            }
        }

        let observed = Arc::new(Mutex::new(Vec::new()));
        let blob =
            make_envelope(serde_json::json!({ "greeting": "bounded", "api_token": "token-key" }));
        let blob_bytes = u64::try_from(blob.len()).expect("fixture length");
        let ctx = ctx_with_config_and_secrets(
            RecordingConfigStore {
                blob,
                observed: Arc::clone(&observed),
            },
            "the_key",
            RecordingSecretStore {
                observed: Arc::clone(&observed),
            },
            "vault",
        );

        let AppConfig(cfg) = AppConfig::<SecretCfg>::from_request(&ctx)
            .await
            .expect("bounded extraction");
        assert_eq!(cfg.api_token, "secret");
        assert_eq!(cfg.greeting, "bounded");

        let observations = observed.lock().expect("observations");
        let [root, secret] = observations.as_slice() else {
            panic!("expected one config and one secret read: {observations:?}");
        };
        let limits = ConfigExtractionLimits::default();
        assert_eq!(root.1, limits.max_backend_bytes);
        assert_eq!(root.2, limits.max_blob_bytes);
        assert_eq!(secret.0, root.0, "deadline must not reset");
        assert_eq!(secret.1, root.1 - blob_bytes, "remaining backend allowance");
        assert_eq!(secret.2, limits.max_secret_bytes);
    }

    #[tokio::test]
    async fn app_config_extractor_reports_missing_bindings_and_backend_failures() {
        use StoreExtractionReason as Reason;

        let request = ctx(Body::empty(), PathParams::default());
        let missing = AppConfig::<FixtureCfg>::from_request(&request)
            .await
            .expect_err("no registry must error");
        assert_eq!(
            missing.store_extraction_reason(),
            Some(Reason::MissingRegistry)
        );
        assert!(
            missing
                .message()
                .contains("no default config store registered"),
            "{missing:?}"
        );

        for (case, result, expected) in [
            ("missing blob", Ok(None), Reason::MissingBlob),
            (
                "offline",
                Err(ConfigStoreError::unavailable("backend offline")),
                Reason::BackendUnavailable,
            ),
            (
                "invalid key",
                Err(ConfigStoreError::invalid_key("key is malformed")),
                Reason::InvalidKey,
            ),
            (
                "internal",
                Err(ConfigStoreError::internal(anyhow::anyhow!("disk on fire"))),
                Reason::BackendFailure,
            ),
        ] {
            let context = ctx_with_config_store(FixedConfigRead::one(result), "the_key");
            let error = AppConfig::<FixtureCfg>::from_request(&context)
                .await
                .expect_err(case);
            assert_eq!(
                error.store_extraction_reason(),
                Some(expected),
                "{case}: reason"
            );
            if expected == Reason::MissingBlob {
                assert!(
                    error.message().contains("missing typed app-config blob"),
                    "{case}: {error:?}"
                );
                assert!(
                    error.message().contains("run `<app-cli> config push`"),
                    "{case}: {error:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn app_config_extractor_rejects_malformed_and_unsupported_envelopes() {
        use StoreExtractionReason as Reason;
        use serde_json::json;

        const HASH: &str = "SUPER_SECRET_STORED_HASH";
        let mut env = BlobEnvelope::new(
            json!({ "greeting": "hi", "timeout_ms": 100_u32 }),
            "2026-01-01T00:00:00Z".into(),
        );
        let mut future = serde_json::to_value(&env).expect("envelope");
        let mut kind = future.clone();
        future["version"] = json!(2_u32);
        kind["edgezero_kind"] = json!("new_format");
        let serialized = serde_json::to_string(&env).expect("envelope");
        let body = serialized.strip_prefix('{').expect("JSON object");
        let escaped = format!(r#"{{"edgezero_\u006bind":"new_format",{body}"#);
        env.sha256 = HASH.to_owned();

        for (case, raw, expected, includes, excludes) in [
            (
                "integrity mismatch",
                serde_json::to_string(&env).expect("envelope"),
                Reason::IntegrityMismatch,
                &["integrity check"][..],
                &[HASH][..],
            ),
            (
                "future version",
                future.to_string(),
                Reason::UnsupportedVersion,
                &["redeploy", "version 2"][..],
                &["re-run config push", "push to repair"][..],
            ),
            (
                "unknown kind",
                kind.to_string(),
                Reason::UnsupportedVersion,
                &["redeploy", "edgezero_kind"][..],
                &[][..],
            ),
            (
                "escaped kind",
                escaped,
                Reason::UnsupportedVersion,
                &["edgezero_kind"][..],
                &[][..],
            ),
            (
                "malformed",
                "not-json-at-all".to_owned(),
                Reason::MalformedEnvelope,
                &["not a valid envelope"][..],
                &["not-json-at-all"][..],
            ),
        ] {
            let context = ctx_with_config_store(FixedConfigRead::one(Ok(Some(raw.into()))), "key");
            let error = AppConfig::<FixtureCfg>::from_request(&context)
                .await
                .expect_err(case);
            let message = error.message();
            let folded = message.to_lowercase();
            assert_eq!(
                error.store_extraction_reason(),
                Some(expected),
                "{case}: reason"
            );
            for fragment in includes {
                assert!(
                    folded.contains(fragment),
                    "{case}: expected {fragment:?}: {error:?}"
                );
            }
            for fragment in excludes {
                assert!(
                    !folded.contains(&fragment.to_lowercase()),
                    "{case}: diagnostic exposed {fragment:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn app_config_extractor_rejects_structural_amplification_before_materializing() {
        struct FixedStore(String);
        #[async_trait(?Send)]
        impl ConfigStore for FixedStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(self.0.clone().into()))
            }

            ready_config_store_bounded_read!();
        }

        let mut nested = serde_json::json!("SECRET_SENTINEL");
        for _ in 0_u32..70_u32 {
            nested = serde_json::json!({"": nested});
        }
        let wide = serde_json::json!(vec![(); 8_193]);
        for data in [nested, wide] {
            let raw = serde_json::json!({
                "data": data,
                "generated_at": "2026-01-01",
                "sha256": "invalid",
                "version": 1_u32,
            })
            .to_string();
            let ctx = ctx_with_config_store(FixedStore(raw), "key");
            let err = AppConfig::<FixtureCfg>::from_request(&ctx)
                .await
                .expect_err("structural cap must reject before envelope materialization");
            assert_eq!(
                err.store_extraction_reason(),
                Some(StoreExtractionReason::StructuralLimit)
            );
            assert!(err.message().contains("JSON structure"), "{err:?}");
            assert!(!err.message().contains("SECRET_SENTINEL"));
        }
    }

    #[test]
    fn config_json_structure_limits_are_inclusive_and_keep_malformed_distinct() {
        let raw = serde_json::json!({"data": [null]}).to_string();
        check_json_structure(&raw, 3, 3).expect("exact node and depth caps accept");
        for (depth, nodes) in [(2, 3), (3, 2)] {
            let err = check_json_structure(&raw, depth, nodes).expect_err("cap exceeded");
            assert_eq!(
                err.store_extraction_reason(),
                Some(StoreExtractionReason::StructuralLimit)
            );
        }
        for malformed in [r#"{"data":}"#, "{} true"] {
            let err = check_json_structure(malformed, 3, 3).expect_err("invalid JSON");
            assert_eq!(
                err.store_extraction_reason(),
                Some(StoreExtractionReason::MalformedEnvelope)
            );
        }
        check_json_structure(r#"{"edgezero_\u006bind":"future"}"#, 2, 2)
            .expect("escaped map keys are scanned without changing their semantics");
    }

    #[tokio::test]
    async fn app_config_extractor_redacts_deserialization_failures() {
        const SENTINEL: &str = "SUPER_SECRET_FIELD_VALUE";
        let blob = make_envelope(serde_json::json!({ "greeting": "hi", "timeout_ms": SENTINEL }));
        let context = ctx_with_config_store(FixedConfigRead::one(Ok(Some(blob.into()))), "key");
        let error = AppConfig::<FixtureCfg>::from_request(&context)
            .await
            .expect_err("wrong type");
        assert_eq!(
            error.store_extraction_reason(),
            Some(StoreExtractionReason::Deserialization)
        );
        assert!(
            !error.message().contains(SENTINEL),
            "client message must not echo the stored field value"
        );
        let EdgeError::StoreExtraction { field_path, .. } = &error else {
            panic!("expected typed store error: {error:?}");
        };
        assert_eq!(field_path.as_deref(), Some("<redacted>"));
    }

    // The existing test-utils feature stands in for a compiled implementation.
    // Adapter dev-dependencies enable it during workspace feature unification,
    // so CI also runs this test with core alone to exercise the refusal branch.
    #[tokio::test]
    async fn runtime_approved_diagnostic_tracks_compiled_availability() {
        use crate::config_diagnostics::{ApprovedDiagnostic, ValidationPathSegment};
        use crate::response::IntoResponse as _;
        use std::sync::atomic::{AtomicUsize, Ordering};
        const RULES: &[ApprovedDiagnostic] = &[ApprovedDiagnostic {
            path: &[ValidationPathSegment::Field("implementation")],
            code: "implementation_unavailable",
            explanation: "Enable feature test-utils and rebuild both CLI and serving guest.",
        }];
        #[derive(Debug, Deserialize, crate::AppConfig)]
        #[app_config(diagnostics = RULES)]
        struct CompiledConfig {
            implementation: String,
            #[secret]
            token: String,
        }
        impl Validate for CompiledConfig {
            fn validate(&self) -> Result<(), validator::ValidationErrors> {
                if self.implementation == "test-bidder" && !cfg!(feature = "test-utils") {
                    let mut error = validator::ValidationError::new("implementation_unavailable");
                    error.message = Some(Cow::Owned(format!("unsafe {}", self.token)));
                    error.add_param(Cow::Borrowed("value"), &self.token);
                    let mut errors = validator::ValidationErrors::new();
                    errors.add("implementation", error);
                    Err(errors)
                } else {
                    Ok(())
                }
            }
        }
        struct CountingStore(Arc<AtomicUsize>);
        #[async_trait(?Send)]
        impl ConfigStore for CountingStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(Some(
                    make_envelope(
                        serde_json::json!({"implementation":"test-bidder", "token":"key"}),
                    )
                    .into(),
                ))
            }

            ready_config_store_bounded_read!();
        }
        let reads = Arc::new(AtomicUsize::new(0));
        let secrets = InMemorySecretStore::new([(
            "vault/key",
            bytes::Bytes::from_static(b"RESOLVED_SECRET_CANARY"),
        )]);
        let ctx =
            ctx_with_config_and_secrets(CountingStore(Arc::clone(&reads)), "key", secrets, "vault");
        let result = AppConfig::<CompiledConfig>::from_store(&ctx, "default", Some("key")).await;
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        if cfg!(feature = "test-utils") {
            let loaded = result.expect("compiled implementation accepts same policy");
            assert_eq!(loaded.implementation, "test-bidder");
            assert_eq!(loaded.token, "RESOLVED_SECRET_CANARY");
        } else {
            let error = result.expect_err("missing compiled implementation");
            assert_eq!(error.validation_diagnostics().len(), 1);
            assert!(error.operator_message().contains(RULES[0].explanation));
            assert!(!error.message().contains(RULES[0].explanation));
            assert!(!format!("{error:?} {error}").contains("RESOLVED_SECRET_CANARY"));
            let response = error.into_response().expect("public error");
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(response.headers()["retry-after"], "60");
            let payload: serde_json::Value =
                serde_json::from_slice(response.body().as_bytes().expect("buffered"))
                    .expect("JSON");
            assert!(payload["error"].get("field_path").is_none());
            assert_eq!(payload["error"]["message"], "app config failed validation");
            let body = String::from_utf8_lossy(response.body().as_bytes().expect("buffered"));
            for hidden in [
                RULES[0].explanation,
                RULES[0].code,
                "RESOLVED_SECRET_CANARY",
            ] {
                assert!(!body.contains(hidden));
            }
        }
    }

    #[tokio::test]
    async fn from_store_preserves_approved_nested_list_diagnostic() {
        use crate::config_diagnostics::{ApprovedDiagnostic, ValidationPathSegment};
        const RULES: &[ApprovedDiagnostic] = &[ApprovedDiagnostic {
            path: &[
                ValidationPathSegment::Field("bidders"),
                ValidationPathSegment::Each,
                ValidationPathSegment::Field("implementation"),
            ],
            code: "implementation_unavailable",
            explanation: "Enable feature bidder-x and rebuild CLI and guest.",
        }];
        fn unavailable(_value: &str) -> Result<(), validator::ValidationError> {
            Err(validator::ValidationError::new(
                "implementation_unavailable",
            ))
        }
        #[derive(Debug, Deserialize, Validate)]
        struct Bidder {
            #[validate(custom(function = "unavailable"))]
            implementation: String,
        }
        #[derive(Debug, Deserialize, Validate, crate::AppConfig)]
        #[app_config(diagnostics = RULES)]
        struct NestedPolicy {
            #[validate(nested)]
            bidders: Vec<Bidder>,
        }
        struct NestedStore;
        #[async_trait(?Send)]
        impl ConfigStore for NestedStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(
                    make_envelope(serde_json::json!({"bidders":[{"implementation":"bidder-x"}]}))
                        .into(),
                ))
            }

            ready_config_store_bounded_read!();
        }
        let ctx = ctx_with_config_store(NestedStore, "key");
        let error = AppConfig::<NestedPolicy>::from_store(&ctx, "default", None)
            .await
            .expect_err("unavailable");
        assert_eq!(error.validation_diagnostics().len(), 1);
        assert_eq!(
            error.validation_diagnostics()[0].field_path(),
            "bidders[0].implementation"
        );
        assert_eq!(
            error.validation_diagnostics()[0].explanation(),
            RULES[0].explanation
        );
    }

    #[tokio::test]
    async fn runtime_validation_redacts_untrusted_map_keys() {
        use crate::response::IntoResponse as _;
        use std::sync::OnceLock;
        static RUNTIME_KEY: OnceLock<String> = OnceLock::new();
        #[derive(Debug, Deserialize)]
        struct HostileConfig {
            borrowed: bool,
            key: String,
            nested: bool,
        }
        impl AppConfigMeta for HostileConfig {
            fn secret_fields() -> Vec<SecretField> {
                Vec::new()
            }
        }
        impl Validate for HostileConfig {
            fn validate(&self) -> Result<(), validator::ValidationErrors> {
                let mut errors = validator::ValidationErrors::new();
                let error = validator::ValidationError::new("custom");
                if self.borrowed {
                    // A static lifetime does not prove schema provenance: this
                    // borrowed key was read from configuration at runtime.
                    let key = RUNTIME_KEY.get_or_init(|| self.key.clone()).as_str();
                    errors.add(key, error);
                } else {
                    errors.errors_mut().insert(
                        Cow::Owned(self.key.clone()),
                        validator::ValidationErrorsKind::Field(vec![error]),
                    );
                }
                if self.nested {
                    let mut parent = validator::ValidationErrors::new();
                    parent.errors_mut().insert(
                        Cow::Borrowed("items"),
                        validator::ValidationErrorsKind::List(
                            [(2, Box::new(errors))].into_iter().collect(),
                        ),
                    );
                    errors = parent;
                }
                Err(errors)
            }
        }
        struct HostileStore {
            borrowed: bool,
            nested: bool,
        }
        #[async_trait(?Send)]
        impl ConfigStore for HostileStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(
                    make_envelope(serde_json::json!({
                        "key": "SECRET_MAP_KEY_CANARY",
                        "borrowed": self.borrowed,
                        "nested": self.nested,
                    }))
                    .into(),
                ))
            }

            ready_config_store_bounded_read!();
        }
        for borrowed in [true, false] {
            for nested in [false, true] {
                let ctx = ctx_with_config_store(HostileStore { borrowed, nested }, "key");
                let error = AppConfig::<HostileConfig>::from_request(&ctx)
                    .await
                    .expect_err("invalid");
                let output = format!(
                    "{error:?} {error} {} {}",
                    error.message(),
                    error.operator_message()
                );
                assert!(!output.contains("SECRET_MAP_KEY_CANARY"), "{output}");
                assert!(error.validation_diagnostics().is_empty());
                let response = error.into_response().expect("public error");
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(response.headers()["retry-after"], "60");
                let body: serde_json::Value =
                    serde_json::from_slice(response.body().as_bytes().expect("buffered"))
                        .expect("JSON");
                assert!(body["error"].get("field_path").is_none());
                assert!(!body.to_string().contains("SECRET_MAP_KEY_CANARY"));
            }
        }
    }

    #[tokio::test]
    async fn app_config_extractor_returns_validation_on_validation_failure() {
        use crate::config_store::{ConfigStore, ConfigStoreError};

        // `timeout_ms = 0` violates `range(min = 1)`.
        struct ZeroTimeoutStore;
        #[async_trait(?Send)]
        impl ConfigStore for ZeroTimeoutStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                let data = serde_json::json!({ "greeting": "hi", "timeout_ms": 0_u32 });
                Ok(Some(make_envelope(data).into()))
            }

            ready_config_store_bounded_read!();
        }

        let ctx = ctx_with_config_store(ZeroTimeoutStore, "key");
        let err = AppConfig::<FixtureCfg>::from_request(&ctx)
            .await
            .expect_err("validation failure must error");
        assert_eq!(
            err.store_extraction_reason(),
            Some(StoreExtractionReason::Validation)
        );
        if let EdgeError::StoreExtraction { field_path, .. } = &err {
            assert_eq!(
                field_path.as_deref(),
                None,
                "unapproved validation path is omitted: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn app_config_secret_walk_resolves_key_in_default_store() {
        use crate::config_store::{ConfigStore, ConfigStoreError};
        struct BlobStore(String);
        #[async_trait(?Send)]
        impl ConfigStore for BlobStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(self.0.clone().into()))
            }

            ready_config_store_bounded_read!();
        }

        // Blob has `api_token = "my_key_name"` (a key name, not the secret).
        let data = serde_json::json!({ "greeting": "hi", "api_token": "my_key_name" });
        let blob = make_envelope(data);

        // Secret store has "my_key_name" → "s3cr3t".
        let secret_store =
            InMemorySecretStore::new([("vault/my_key_name", bytes::Bytes::from("s3cr3t"))]);

        let ctx = ctx_with_config_and_secrets(BlobStore(blob), "key", secret_store, "vault");
        let AppConfig(cfg) = AppConfig::<SecretCfg>::from_request(&ctx)
            .await
            .expect("secret walk");
        assert_eq!(
            cfg.api_token, "s3cr3t",
            "api_token must hold the RESOLVED secret"
        );
    }

    #[tokio::test]
    async fn app_config_secret_walk_redacts_the_missing_key_name() {
        const SENTINEL: &str = "SUPER_SECRET_KEY_NAME";
        let blob = make_envelope(serde_json::json!({ "greeting": "hi", "api_token": SENTINEL }));
        let context = ctx_with_config_and_secrets(
            FixedConfigRead::one(Ok(Some(blob.into()))),
            "key",
            NoopSecretStore,
            "vault",
        );
        let error = AppConfig::<SecretCfg>::from_request(&context)
            .await
            .expect_err("missing secret must error");
        assert_eq!(
            error.store_extraction_reason(),
            Some(StoreExtractionReason::MissingSecret)
        );
        let EdgeError::StoreExtraction { field_path, .. } = &error else {
            panic!("expected typed store error: {error:?}");
        };
        assert_eq!(
            field_path.as_deref(),
            Some("api_token"),
            "names the secret field"
        );
        assert!(
            !error.message().contains(SENTINEL),
            "does not echo the referenced key"
        );
    }

    #[tokio::test]
    async fn app_config_secret_key_rejected_by_store_is_config_out_of_date() {
        use crate::config_store::{BoundedStoreRead, ConfigStore, ConfigStoreError};
        use crate::response::IntoResponse as _;
        use bytes::Bytes;
        struct BlobStore(String);
        #[async_trait(?Send)]
        impl ConfigStore for BlobStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                Ok(Some(self.0.clone().into()))
            }

            ready_config_store_bounded_read!();
        }

        struct RejectingSecretStore;
        #[async_trait(?Send)]
        impl SecretStore for RejectingSecretStore {
            async fn get_bytes(
                &self,
                _store_name: &str,
                _key: &str,
            ) -> Result<Option<Bytes>, SecretError> {
                panic!("typed extraction must not call unbounded secret reads");
            }

            async fn get_bytes_bounded(
                &self,
                _store_name: &str,
                _key: &str,
                _clock: &MonotonicClock,
                _deadline: Deadline,
                _max_backend_bytes: u64,
                _max_value_bytes: u64,
            ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
                Err(SecretError::Validation("bad name".into()))
            }
        }

        // The key name comes from the operator-pushed blob, so a store rejecting it is a
        // deployment misconfiguration, never the client's fault.
        let blob = make_envelope(serde_json::json!({ "greeting": "hi", "api_token": "api-token" }));
        let ctx =
            ctx_with_config_and_secrets(BlobStore(blob), "key", RejectingSecretStore, "vault");
        let err = AppConfig::<SecretCfg>::from_request(&ctx)
            .await
            .expect_err("rejected secret key must error");
        assert_eq!(
            err.store_extraction_reason(),
            Some(StoreExtractionReason::InvalidSecretKey)
        );
        let response = err.into_response().expect("response");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .map(HeaderValue::as_bytes),
            Some(b"60".as_slice())
        );
        let body: serde_json::Value =
            serde_json::from_slice(response.body().as_bytes().expect("buffered body"))
                .expect("JSON error body");
        assert_eq!(body["error"]["kind"], "config_out_of_date");
        assert_eq!(body["error"]["field_path"], "api_token");
    }

    // Build a RequestContext whose default secret store maps `default/{key}` ->
    // `value`, for exercising `secret_walk` directly.
    fn ctx_with_default_secret_store(key: &str, value: &str) -> RequestContext {
        ctx_with_default_secret_store_map(&[(key, value)])
    }

    // Multi-entry variant of `ctx_with_default_secret_store`.
    fn ctx_with_default_secret_store_map(entries: &[(&str, &str)]) -> RequestContext {
        let store = InMemorySecretStore::new(entries.iter().map(|(key, value)| {
            (
                format!("default/{key}"),
                bytes::Bytes::from((*value).to_owned()),
            )
        }));
        let bound = BoundSecretStore::new(SecretHandle::new(Arc::new(store)), "default".to_owned());
        let registry: SecretRegistry = StoreRegistry::single_id("default".to_owned(), bound);
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/cfg")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        RequestContext::new(request, PathParams::default())
    }

    // Build a RequestContext whose secret store `store_id` maps
    // `{store_id}/{key}` -> `value`, resolvable via `ctx.secret_store(store_id)`.
    fn ctx_with_named_secret_store(store_id: &str, key: &str, value: &str) -> RequestContext {
        let store = InMemorySecretStore::new([(
            format!("{store_id}/{key}"),
            bytes::Bytes::from(value.to_owned()),
        )]);
        let bound = BoundSecretStore::new(SecretHandle::new(Arc::new(store)), store_id.to_owned());
        let registry: SecretRegistry = StoreRegistry::single_id(store_id.to_owned(), bound);
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/cfg")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        RequestContext::new(request, PathParams::default())
    }

    #[tokio::test]
    async fn secret_walk_replaces_nested_values() {
        use serde_json::json;

        let context = ctx_with_default_secret_store_map(&[
            ("dd_key", "resolved-dd"),
            ("k0", "v0"),
            ("k1", "v1"),
        ]);
        let mut nested = json!({ "integrations": { "datadome": { "server_side_key": "dd_key" } } });
        test_secret_walk::<NestedCfg>(&context, &mut nested)
            .await
            .expect("nested object");
        assert_eq!(
            nested["integrations"]["datadome"]["server_side_key"],
            "resolved-dd"
        );
        let mut array = json!({ "partners": [{ "api_key": "k0" }, { "api_key": "k1" }] });
        test_secret_walk::<ArrayCfg>(&context, &mut array)
            .await
            .expect("array");
        assert_eq!(array["partners"][0]["api_key"], "v0");
        assert_eq!(array["partners"][1]["api_key"], "v1");

        let named = ctx_with_named_secret_store("named", "tok_key", "TOK");
        let mut data = json!({ "vaulted": { "token": "tok_key", "vault": "named" } });
        test_secret_walk::<NamedStoreCfg>(&named, &mut data)
            .await
            .expect("named store");
        assert_eq!(data["vaulted"]["token"], "TOK");
        assert_eq!(data["vaulted"]["vault"], "named");

        let mut missing_sibling = json!({ "vaulted": { "token": "tok_key" } });
        let error = test_secret_walk::<NamedStoreCfg>(&named, &mut missing_sibling)
            .await
            .expect_err("missing store_ref sibling");
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(error.to_string().contains("vaulted.token"), "{error}");
    }

    #[tokio::test]
    async fn secret_walk_leaves_absent_and_null_optional_fields_untouched() {
        use serde_json::json;

        let context = ctx_with_default_secret_store("unused", "unused");
        for (case, mut data, nested) in [
            ("absent top-level leaf", json!({ "greeting": "hi" }), false),
            ("null top-level leaf", json!({ "maybe_key": null }), false),
            ("absent intermediate", json!({ "integrations": {} }), true),
            (
                "null intermediate",
                json!({ "integrations": { "datadome": null } }),
                true,
            ),
            (
                "absent nested leaf",
                json!({ "integrations": { "datadome": {} } }),
                true,
            ),
        ] {
            let before = data.clone();
            if nested {
                test_secret_walk::<OptionalNestedCfg>(&context, &mut data)
                    .await
                    .expect(case);
            } else {
                test_secret_walk::<OptionalCfg>(&context, &mut data)
                    .await
                    .expect(case);
            }
            assert_eq!(data, before, "{case}: data unchanged");
        }
    }

    #[tokio::test]
    async fn secret_walk_requires_intermediates_and_object_parents() {
        use serde_json::json;

        let context = ctx_with_default_secret_store("unused", "unused");
        let mut missing_leaf = json!({ "integrations": { "datadome": {} } });
        let leaf = test_secret_walk::<NestedCfg>(&context, &mut missing_leaf)
            .await
            .expect_err("required nested leaf");
        assert_eq!(leaf.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            leaf.to_string()
                .contains("integrations.datadome.server_side_key"),
            "{leaf}"
        );
        let mut missing_parent = json!({ "greeting": "hi" });
        let parent = test_secret_walk::<OptionalNestedCfg>(&context, &mut missing_parent)
            .await
            .expect_err("required intermediate with optional leaf");
        assert_eq!(parent.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(parent.to_string().contains("integrations"), "{parent}");

        for (case, terminal, expected_path) in [
            (
                "scalar at optional intermediate parent",
                false,
                "integrations",
            ),
            (
                "scalar at optional leaf parent",
                true,
                "integrations.webhook_key",
            ),
        ] {
            let mut data = json!({ "integrations": "not-an-object" });
            let outcome = if terminal {
                test_secret_walk::<TerminalOptionalCfg>(&context, &mut data).await
            } else {
                test_secret_walk::<OptionalNestedCfg>(&context, &mut data).await
            };
            let error = outcome.expect_err(case);
            assert_eq!(
                error.status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "{case}: status"
            );
            if !terminal {
                assert!(error.to_string().contains(expected_path), "{case}: {error}");
            }
            let EdgeError::StoreExtraction {
                reason, field_path, ..
            } = &error
            else {
                panic!("{case}: malformed parent must be typed: {error:?}");
            };
            assert_eq!(
                *reason,
                StoreExtractionReason::Deserialization,
                "{case}: reason"
            );
            assert_eq!(field_path.as_deref(), Some(expected_path), "{case}: path");
        }
    }

    #[tokio::test]
    async fn app_config_named_reads_different_key() {
        struct KeyEchoStore;
        #[async_trait(?Send)]
        impl ConfigStore for KeyEchoStore {
            async fn get(&self, key: &str) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                // Return a blob whose `greeting` equals the key being looked up.
                let data = serde_json::json!({ "greeting": key, "timeout_ms": 200_u32 });
                Ok(Some(make_envelope(data).into()))
            }

            ready_config_store_bounded_read!();
        }

        let ctx = ctx_with_config_store(KeyEchoStore, "default_key");
        // `named` should use "custom_key", not the binding's default_key.
        let cfg = AppConfig::<FixtureCfg>::named(&ctx, "custom_key")
            .await
            .expect("named succeeds");
        assert_eq!(cfg.greeting, "custom_key", "`named` used the explicit key");
    }

    #[tokio::test]
    async fn app_config_from_store_reads_non_default_store() {
        use std::collections::BTreeMap;

        struct NamedStore(&'static str);
        #[async_trait(?Send)]
        impl ConfigStore for NamedStore {
            async fn get(
                &self,
                _key: &str,
            ) -> Result<Option<crate::ConfigValue>, ConfigStoreError> {
                let data = serde_json::json!({ "greeting": self.0, "timeout_ms": 300_u32 });
                Ok(Some(make_envelope(data).into()))
            }

            ready_config_store_bounded_read!();
        }

        // Wire two config stores: "primary" (default) and "secondary".
        let primary_binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(NamedStore("from-primary"))),
            default_key: "pk".to_owned(),
        };
        let secondary_binding = ConfigStoreBinding {
            handle: ConfigStoreHandle::new(Arc::new(NamedStore("from-secondary"))),
            default_key: "sk".to_owned(),
        };
        let registry: ConfigRegistry = StoreRegistry::new(
            [
                ("primary".to_owned(), primary_binding),
                ("secondary".to_owned(), secondary_binding),
            ]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
            "primary".to_owned(),
        );
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/cfg")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(registry);
        let ctx = RequestContext::new(request, PathParams::default());

        // from_store with store_id = "secondary", key = None (uses binding's default_key).
        let cfg = AppConfig::<FixtureCfg>::from_store(&ctx, "secondary", None)
            .await
            .expect("from_store secondary");
        assert_eq!(cfg.greeting, "from-secondary");
    }

    // -- Runtime validation of resolved secret values (spec 3.3.8) -----------

    #[tokio::test]
    async fn runtime_validates_resolved_secrets_without_disclosing_invalid_values() {
        use crate::response::IntoResponse as _;

        #[derive(Debug, Deserialize, Validate)]
        struct SecretLen {
            #[validate(length(min = 100_u64))]
            api_token: String,
        }

        impl AppConfigMeta for SecretLen {
            fn secret_fields() -> Vec<SecretField> {
                vec![SecretField {
                    kind: SecretKind::KeyInDefault,
                    path: vec![SecretPathSegment::Field(Cow::Borrowed("api_token"))],
                    optional: false,
                }]
            }
        }

        let long_secret = "long-enough".repeat(10);
        let blob = make_envelope(serde_json::json!({ "api_token": "short" }));
        for (case, value, valid) in [
            ("valid resolved value", long_secret.as_str(), true),
            ("short resolved value", "short", false),
            (
                "sensitive resolved value",
                "s3cr3t-DEADBEEF-do-not-leak",
                false,
            ),
        ] {
            let store =
                InMemorySecretStore::new([("vault/short", bytes::Bytes::from(value.to_owned()))]);
            let context = ctx_with_config_and_secrets(
                FixedConfigRead::one(Ok(Some(blob.clone().into()))),
                "key",
                store,
                "vault",
            );
            match AppConfig::<SecretLen>::from_request(&context).await {
                Ok(AppConfig(config)) => {
                    assert!(valid, "{case}: validator accepted a short secret");
                    assert_eq!(config.api_token, value, "{case}: resolved value");
                }
                Err(error) => {
                    assert!(!valid, "{case}: validator must see the resolved value");
                    assert_eq!(
                        error.store_extraction_reason(),
                        Some(StoreExtractionReason::Validation),
                        "{case}: reason"
                    );
                    let EdgeError::StoreExtraction { field_path, .. } = &error else {
                        panic!("{case}: expected typed store error");
                    };
                    assert_eq!(field_path.as_deref(), None, "{case}: unapproved path");
                    assert_eq!(
                        error.message(),
                        "app config failed validation",
                        "{case}: message"
                    );
                    assert!(
                        !error.message().contains(value),
                        "{case}: error disclosed a secret"
                    );
                    let response = error.into_response().expect(case);
                    let body =
                        String::from_utf8_lossy(response.body().as_bytes().unwrap_or_default());
                    assert!(!body.contains(value), "{case}: response disclosed a secret");
                }
            }
        }
    }

    #[tokio::test]
    async fn state_extractor_resolves_registered_value() {
        let mut request = request_builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .expect("request");
        request.extensions_mut().insert(Arc::new(AppStateFixture {
            name: "demo".to_owned(),
        }));
        request.extensions_mut().insert(AppStateFixture {
            name: "x".to_owned(),
        });
        let ctx = RequestContext::new(request, PathParams::default());

        let state = State::<Arc<AppStateFixture>>::from_request(&ctx)
            .await
            .expect("state present");

        // Deref: State<Arc<AppStateFixture>> -> Arc<AppStateFixture> -> AppStateFixture
        assert_eq!(state.name, "demo");
        assert_eq!(state.into_inner().name, "demo");
        let direct = State::<AppStateFixture>::from_request(&ctx)
            .await
            .expect("direct state");
        assert_eq!(
            *direct,
            AppStateFixture {
                name: "x".to_owned()
            }
        );
        assert_eq!(
            direct.into_inner(),
            AppStateFixture {
                name: "x".to_owned()
            }
        );
    }

    #[tokio::test]
    async fn state_extractor_missing_registration_is_internal_error() {
        let request = request_builder()
            .method(Method::GET)
            .uri("/")
            .body(Body::empty())
            .expect("request");
        let ctx = RequestContext::new(request, PathParams::default());

        // `.err().expect(..)` (not `expect_err`) so we don't require
        // `State<T>: Debug` — extractors here mirror Json/Path and omit it.
        let err = State::<Arc<AppStateFixture>>::from_request(&ctx)
            .await
            .err()
            .expect("missing state must surface as an error, not a default");
        assert_eq!(err.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
