use log::LevelFilter;
use serde::de::Error as DeError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::Arc;
use std::{env, fs, io};
use validator::{Validate, ValidationError};

/// Default Cloudflare Durable Object namespace binding name for `EdgeZero`
/// record-capable KV stores.
pub const DEFAULT_CLOUDFLARE_RECORD_BINDING: &str = "EDGEZERO_RECORD_SHARDS";

/// Longest accepted client identity name.
pub const MAX_CLIENT_IDENTITY_NAME_LEN: usize = 64;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AtomicHost {
    pub host: HostPat,
    pub port: Port,
    pub scheme: Scheme,
}

impl AtomicHost {
    /// Whether this canonical allowlist entry admits one concrete origin.
    ///
    /// `host` must already be canonical: lowercase ASCII, with IPv6 literals in
    /// brackets as [`canonicalize_outbound_host`] renders them. A wildcard
    /// subdomain admits subdomains only, never its apex.
    #[inline]
    #[must_use]
    pub fn permits(&self, scheme: Scheme, host: &str, port: u16) -> bool {
        if self.scheme != scheme {
            return false;
        }
        let port_admitted = match self.port {
            Port::Any => true,
            Port::Exact(exact) => exact == port,
        };
        let host_admitted = match &self.host {
            HostPat::Any => true,
            HostPat::Exact(exact) => exact == host,
            HostPat::WildcardSubdomain(suffix) => host
                .strip_suffix(suffix.as_str())
                .and_then(|prefix| prefix.strip_suffix('.'))
                .is_some_and(|label| !label.is_empty()),
        };
        port_admitted && host_admitted
    }

    fn render_host_and_port(&self, scheme: &str, host: &str) -> String {
        let mut rendered = format!("{scheme}://{host}");
        match self.port {
            Port::Any => rendered.push_str(":*"),
            Port::Exact(port) if port != self.scheme.default_port() => {
                rendered.push(':');
                rendered.push_str(&port.to_string());
            }
            Port::Exact(_) => {}
        }
        rendered
    }

    #[inline]
    #[must_use]
    pub fn render_spin_host(&self) -> String {
        let scheme = match self.scheme {
            Scheme::Http => "http",
            Scheme::Https => "https",
        };
        let host = match &self.host {
            HostPat::Any => "*",
            HostPat::Exact(host) => host,
            HostPat::WildcardSubdomain(host) => return self.render_wildcard_host(scheme, host),
        };
        self.render_host_and_port(scheme, host)
    }

    fn render_wildcard_host(&self, scheme: &str, host: &str) -> String {
        self.render_host_and_port(scheme, &format!("*.{host}"))
    }
}

/// Compile-time manifest state exposed by macro-generated application hooks.
///
/// This distinguishes an application without a baked manifest from a corrupt
/// baked contract so capability enforcement cannot fail open.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum BakedManifest {
    /// No manifest was baked into this application.
    Absent,
    /// A baked manifest was present but could not be reconstructed safely.
    Malformed(&'static str),
    /// A parsed, validated, and finalized baked manifest.
    Present(&'static Manifest),
}

impl BakedManifest {
    /// Borrow this baked state as the lifetime-neutral capability-gate input.
    #[must_use]
    #[inline]
    pub fn as_contract(&self) -> ManifestContract<'_> {
        match self {
            Self::Absent => ManifestContract::None,
            Self::Malformed(reason) => ManifestContract::Malformed(reason),
            Self::Present(manifest) => ManifestContract::Present(manifest),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
#[non_exhaustive]
pub enum Capability {
    /// Bounded tasks that start after the response leaves the adapter.
    AfterResponseTasks,
    BufferedResponseContentLength,
    ConfigReadAllocationBounds,
    ConfigReadDeadlines,
    InboundReadDeadlines,
    IngressAdmission,
    IngressAdmissionAbort,
    LazyStreamedResponsePassthrough,
    OutboundAuthorityOverride,
    OutboundBatchCancellation,
    OutboundBatchCompletionOrder,
    OutboundBatchSlotIsolation,
    OutboundCacheBypass,
    /// Presents a declared TLS client certificate on outbound requests that select it.
    OutboundClientIdentity,
    OutboundCompleteResourceAccounting,
    OutboundConnectTimeout,
    OutboundDeadlines,
    /// Retains text-free provider causes at existing SDK failure boundaries.
    /// Does not recover causes hidden by the provider or qualify hosted transport behavior.
    OutboundFailureDiagnostics,
    OutboundFlexiblePhaseBudget,
    OutboundHeaderFidelity,
    OutboundHttp,
    OutboundImageOptimizer,
    /// Shared explicit redirect policy; transport deadlines and cancellation stay separate.
    OutboundRedirectFollowing,
    RawIngressFramingValidation,
    RawIngressHeadLimits,
    ResponseEgressAbort,
    ResponseEgressBackpressure,
    ResponseEgressCompletion,
    ResponseWriteDeadlines,
    StreamedUploadDeadlines,
}

impl Capability {
    #[expect(
        clippy::allow_attributes,
        reason = "the included macro copy is private while the core API is public"
    )]
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "the public capability contract specifies as_str(&self)"
    )]
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AfterResponseTasks => "after-response-tasks",
            Self::BufferedResponseContentLength => "buffered-response-content-length",
            Self::ConfigReadAllocationBounds => "config-read-allocation-bounds",
            Self::ConfigReadDeadlines => "config-read-deadlines",
            Self::InboundReadDeadlines => "inbound-read-deadlines",
            Self::IngressAdmission => "ingress-admission",
            Self::IngressAdmissionAbort => "ingress-admission-abort",
            Self::LazyStreamedResponsePassthrough => "lazy-streamed-response-passthrough",
            Self::OutboundAuthorityOverride => "outbound-authority-override",
            Self::OutboundBatchCancellation => "outbound-batch-cancellation",
            Self::OutboundBatchCompletionOrder => "outbound-batch-completion-order",
            Self::OutboundBatchSlotIsolation => "outbound-batch-slot-isolation",
            Self::OutboundCacheBypass => "outbound-cache-bypass",
            Self::OutboundClientIdentity => "outbound-client-identity",
            Self::OutboundCompleteResourceAccounting => "outbound-complete-resource-accounting",
            Self::OutboundConnectTimeout => "outbound-connect-timeout",
            Self::OutboundDeadlines => "outbound-deadlines",
            Self::OutboundFailureDiagnostics => "outbound-failure-diagnostics",
            Self::OutboundFlexiblePhaseBudget => "outbound-flexible-phase-budget",
            Self::OutboundHeaderFidelity => "outbound-header-fidelity",
            Self::OutboundHttp => "outbound-http",
            Self::OutboundImageOptimizer => "outbound-image-optimizer",
            Self::OutboundRedirectFollowing => "outbound-redirect-following",
            Self::RawIngressFramingValidation => "raw-ingress-framing-validation",
            Self::RawIngressHeadLimits => "raw-ingress-head-limits",
            Self::ResponseEgressAbort => "response-egress-abort",
            Self::ResponseEgressBackpressure => "response-egress-backpressure",
            Self::ResponseEgressCompletion => "response-egress-completion",
            Self::ResponseWriteDeadlines => "response-write-deadlines",
            Self::StreamedUploadDeadlines => "streamed-upload-deadlines",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum CapabilitySupport {
    BestEffort,
    BoundedCooperative,
    Native,
    Unsupported,
}

/// Manifest input accepted by runtime capability gates.
///
/// File-backed manifests may be borrowed for any lifetime, while a baked
/// manifest converts through [`BakedManifest::as_contract`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum ManifestContract<'manifest> {
    /// A manifest contract exists but cannot be verified.
    Malformed(&'static str),
    /// No capability contract exists.
    None,
    /// A parsed and validated manifest contract.
    Present(&'manifest Manifest),
}

impl<'manifest> ManifestContract<'manifest> {
    /// Convert an optional file-backed manifest reference into a contract.
    #[must_use]
    #[inline]
    pub fn from_opt(manifest: Option<&'manifest Manifest>) -> Self {
        manifest.map_or(Self::None, Self::Present)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum HostParseError {
    Empty,
    FragmentNotAllowed,
    InvalidHost,
    InvalidPort,
    InvalidScheme,
    InvalidWildcard,
    MissingAuthority,
    NonAsciiHost,
    PathNotAllowed,
    QueryNotAllowed,
    UserinfoNotAllowed,
    Whitespace,
}

impl fmt::Display for HostParseError {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "host entry is empty",
            Self::FragmentNotAllowed => "fragment is not allowed",
            Self::InvalidHost => "host is invalid",
            Self::InvalidPort => "port must be * or 1..=65535",
            Self::InvalidScheme => "scheme must be http or https",
            Self::InvalidWildcard => "wildcard is invalid",
            Self::MissingAuthority => "authority is required",
            Self::NonAsciiHost => "host must be ASCII",
            Self::PathNotAllowed => "path is not allowed",
            Self::QueryNotAllowed => "query is not allowed",
            Self::UserinfoNotAllowed => "userinfo is not allowed",
            Self::Whitespace => "whitespace is not allowed",
        })
    }
}

#[expect(
    clippy::missing_trait_methods,
    reason = "HostParseError has no source or backtrace data beyond Display"
)]
impl Error for HostParseError {}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum HostPat {
    Any,
    Exact(String),
    WildcardSubdomain(String),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Port {
    Any,
    Exact(u16),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

pub struct ManifestLoader {
    manifest: Arc<Manifest>,
}

impl ManifestLoader {
    /// # Errors
    /// Returns an [`io::Error`] if `path` cannot be read, or the file content cannot be parsed/validated as an `EdgeZero` manifest.
    #[inline]
    pub fn from_path(path: &Path) -> Result<Self, io::Error> {
        let contents = fs::read_to_string(path)?;
        let mut manifest = deserialize_manifest(&contents)?;
        let cwd = env::current_dir()?;
        let root_path = resolve_root_path(path, &cwd);
        manifest.root = Some(root_path);
        manifest
            .validate()
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
        manifest.finalize();
        Ok(Self {
            manifest: Arc::new(manifest),
        })
    }

    /// Loads a manifest from a static, in-process TOML string —
    /// fixture data in tests, build-time compile-checks, and the
    /// `app!` macro's compile-time consumption are the in-tree callers.
    /// The portable store-registry rewrite removed the per-adapter
    /// `run_app(include_str!("edgezero.toml"), …)` shape, so an adapter
    /// binary no longer carries the manifest at runtime; the portable
    /// store registry it would have extracted is baked into
    /// `Hooks::stores()` by the macro instead.
    ///
    /// # Panics
    /// Panics if `contents` is not valid TOML or fails validation.
    /// Because `contents` is statically known to the caller (a
    /// compile-time literal in the macro / tests), a parse failure
    /// indicates corruption that can't be recovered at runtime, and
    /// surfacing it as a clear panic is the right behaviour. Callers
    /// with a fallible input source (file paths, network, user input)
    /// should use [`ManifestLoader::try_load_from_str`] or
    /// [`ManifestLoader::from_path`].
    #[expect(
        clippy::panic,
        reason = "load_from_str only consumes statically-known manifest \
                  literals (macro/tests); a parse error means the caller's \
                  static input is corrupt and cannot recover"
    )]
    #[must_use]
    #[inline]
    pub fn load_from_str(contents: &str) -> Self {
        Self::try_load_from_str(contents).unwrap_or_else(|err| panic!("invalid manifest: {err}"))
    }

    #[must_use]
    #[inline]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// # Errors
    /// Returns an [`io::Error`] if `contents` is not valid TOML or fails manifest validation.
    #[inline]
    pub fn try_load_from_str(contents: &str) -> Result<Self, io::Error> {
        let mut manifest = deserialize_manifest(contents)?;
        manifest
            .validate()
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        manifest.finalize();
        Ok(Self {
            manifest: Arc::new(manifest),
        })
    }
}

#[derive(Debug, Deserialize, Serialize, Validate)]
#[serde(deny_unknown_fields)]
#[validate(schema(function = "validate_manifest_adapter_keys_case_unique"))]
#[validate(schema(function = "validate_manifest_adapter_geo_placement"))]
#[validate(schema(function = "validate_manifest_adapter_client_metadata_placement"))]
#[validate(schema(function = "validate_manifest_adapter_records"))]
#[validate(schema(function = "validate_manifest_client_identity_stores"))]
#[validate(schema(
    function = "validate_manifest_fastly_logging",
    skip_on_field_errors = false
))]
#[expect(
    clippy::partial_pub_fields,
    reason = "deserialized fields are pub for the public API; internal state is private"
)]
pub struct Manifest {
    #[serde(default)]
    #[validate(nested)]
    pub adapters: BTreeMap<String, ManifestAdapter>,
    #[serde(default)]
    #[validate(nested)]
    pub app: ManifestApp,
    #[serde(default)]
    #[validate(nested)]
    pub capabilities: ManifestCapabilities,
    #[serde(default)]
    #[validate(nested)]
    pub environment: ManifestEnvironment,
    #[serde(default)]
    #[validate(nested)]
    pub logging: ManifestLogging,
    #[serde(skip)]
    logging_resolved: BTreeMap<String, ResolvedLoggingConfig>,
    #[serde(skip)]
    root: Option<PathBuf>,
    #[serde(default)]
    #[validate(nested)]
    pub stores: ManifestStores,
    #[serde(default)]
    #[validate(nested)]
    pub triggers: ManifestTriggers,
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[serde(deny_unknown_fields)]
#[validate(schema(function = "validate_capabilities_disjoint"))]
#[non_exhaustive]
pub struct ManifestCapabilities {
    #[serde(default)]
    pub optional: Vec<Capability>,
    #[serde(default)]
    #[validate(nested)]
    pub outbound: ManifestOutboundCapability,
    #[serde(default)]
    pub required: Vec<Capability>,
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestOutboundCapability {
    /// Named TLS client identities, keyed by identity name. Only logical store
    /// IDs live here; hosts, certificates and keys are bound at runtime.
    #[serde(
        default,
        rename = "client-identities",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    #[validate(custom(function = "validate_client_identity_names"))]
    pub client_identities: BTreeMap<String, ClientIdentityDeclaration>,
    #[serde(default)]
    #[validate(length(min = 1_u64), custom(function = "validate_outbound_hosts"))]
    pub hosts: Option<Vec<String>>,
}

/// One `[capabilities.outbound.client-identities.<name>]` entry.
///
/// Both stores are optional. An omitted store resolves to that kind's declared
/// default; adapters that read their binding from stores reject an identity
/// whose store cannot be resolved.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ClientIdentityDeclaration {
    #[serde(
        default,
        rename = "config-store",
        skip_serializing_if = "Option::is_none"
    )]
    pub config_store: Option<String>,
    #[serde(
        default,
        rename = "secret-store",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_store: Option<String>,
}

impl ClientIdentityDeclaration {
    /// The logical `[stores.config]` ID this identity reads from, if one resolves.
    #[inline]
    #[must_use]
    pub fn resolved_config_store<'manifest>(
        &'manifest self,
        stores: &'manifest ManifestStores,
    ) -> Option<&'manifest str> {
        resolve_identity_store(self.config_store.as_deref(), stores.config.as_ref())
    }

    /// The logical `[stores.secrets]` ID this identity reads from, if one resolves.
    #[inline]
    #[must_use]
    pub fn resolved_secret_store<'manifest>(
        &'manifest self,
        stores: &'manifest ManifestStores,
    ) -> Option<&'manifest str> {
        resolve_identity_store(self.secret_store.as_deref(), stores.secrets.as_ref())
    }
}

impl Manifest {
    /// Look up a `[adapters.<name>]` entry by adapter name, matching
    /// case-insensitively against the manifest's declared keys.
    ///
    /// Returns `(canonical_key, config)` where `canonical_key` is the
    /// EXACT spelling the operator wrote in `edgezero.toml` — callers
    /// use it for error messages and downstream lookups so the
    /// surface presented to the user matches the manifest text.
    ///
    /// Case-folded duplicates (e.g. both `[adapters.fastly]` and
    /// `[adapters.Fastly]` declared) are rejected at manifest load
    /// time by `validate_manifest_adapter_keys_case_unique`, so this
    /// helper sees at most one match.
    #[must_use]
    #[inline]
    pub fn adapter_entry(&self, name: &str) -> Option<(&String, &ManifestAdapter)> {
        let needle = name.to_ascii_lowercase();
        self.adapters
            .iter()
            .find(|(key, _cfg)| key.to_ascii_lowercase() == needle)
    }

    /// Whether `[adapters.<adapter>.client_info] direct_ingress` is on. Off when the adapter
    /// or its `client_info` table is absent.
    #[must_use]
    #[inline]
    pub fn client_info_direct_ingress(&self, adapter: &str) -> bool {
        self.adapter_entry(adapter)
            .and_then(|(_, config)| config.client_info)
            .is_some_and(ManifestAdapterClientInfo::direct_ingress)
    }

    /// The Durable Object namespace binding name for Cloudflare record stores.
    ///
    /// Returns `[adapters.cloudflare.records].binding` when configured, or
    /// [`DEFAULT_CLOUDFLARE_RECORD_BINDING`] otherwise.
    #[must_use]
    #[inline]
    pub fn cloudflare_record_binding(&self) -> &str {
        self.cloudflare_records()
            .map_or(DEFAULT_CLOUDFLARE_RECORD_BINDING, |records| {
                records.resolved_binding()
            })
    }

    /// `[adapters.cloudflare.records]` declaration when present.
    #[must_use]
    #[inline]
    pub fn cloudflare_records(&self) -> Option<&ManifestAdapterRecords> {
        let (_, config) = self.adapter_entry("cloudflare")?;
        config.records.as_ref()
    }

    #[must_use]
    #[inline]
    pub fn environment(&self) -> &ManifestEnvironment {
        &self.environment
    }

    #[inline]
    pub fn environment_for(&self, adapter: &str) -> ResolvedEnvironment {
        let adapter_lower = adapter.to_ascii_lowercase();

        let variables = self
            .environment
            .variables
            .iter()
            .filter(|binding| binding.applies_to_adapter(&adapter_lower))
            .map(ResolvedEnvironmentBinding::from_manifest)
            .collect();

        let secrets = self
            .environment
            .secrets
            .iter()
            .filter(|binding| binding.applies_to_adapter(&adapter_lower))
            .map(ResolvedEnvironmentBinding::from_manifest)
            .collect();

        ResolvedEnvironment { secrets, variables }
    }

    pub(crate) fn finalize(&mut self) {
        let mut resolved = BTreeMap::new();

        for (adapter, cfg) in &self.adapters {
            if cfg.logging.is_specified() {
                resolved.insert(
                    adapter.to_ascii_lowercase(),
                    ResolvedLoggingConfig::from_manifest(&cfg.logging),
                );
            }
        }

        for (adapter, cfg) in &self.logging.adapters {
            resolved
                .entry(adapter.to_ascii_lowercase())
                .or_insert_with(|| ResolvedLoggingConfig::from_manifest(cfg));
        }

        self.logging_resolved = resolved;
    }

    /// Parse, validate, and finalize JSON emitted by the `app!` macro.
    ///
    /// This is macro-support API. Call it at most once per application process;
    /// a successful call intentionally leaks one manifest so generated hooks can
    /// expose it for the process lifetime.
    #[doc(hidden)]
    #[inline]
    #[must_use]
    pub fn from_baked_json(json: &'static str) -> BakedManifest {
        let value: serde_json::Value = match serde_json::from_str(json) {
            Ok(value) => value,
            Err(_error) => {
                return BakedManifest::Malformed("baked manifest did not parse");
            }
        };
        if reject_misplaced_capabilities_json(&value).is_err() {
            return BakedManifest::Malformed("baked manifest has misplaced capabilities");
        }
        let mut manifest: Self = match serde_json::from_value(value) {
            Ok(manifest) => manifest,
            Err(_error) => {
                return BakedManifest::Malformed("baked manifest did not parse");
            }
        };
        if manifest.validate().is_err() {
            return BakedManifest::Malformed("baked manifest failed validation");
        }
        manifest.finalize();
        BakedManifest::Present(Box::leak(Box::new(manifest)))
    }

    #[must_use]
    #[inline]
    pub fn logging_for(&self, adapter: &str) -> Option<&ResolvedLoggingConfig> {
        self.logging_resolved.get(&adapter.to_ascii_lowercase())
    }

    #[must_use]
    #[inline]
    pub fn logging_or_default(&self, adapter: &str) -> ResolvedLoggingConfig {
        self.logging_for(adapter).cloned().unwrap_or_default()
    }

    #[must_use]
    #[inline]
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Returns whether the secret store should be attached for a given adapter.
    ///
    /// True whenever a `[stores.secrets]` section is declared.
    #[must_use]
    #[inline]
    pub fn secret_store_enabled(&self, _adapter: &str) -> bool {
        self.stores.secrets.is_some()
    }
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestApp {
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[validate(length(min = 1_u64))]
    pub kind: Option<String>,
    #[serde(default)]
    pub middleware: Vec<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[validate(length(min = 1_u64))]
    pub version: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestTriggers {
    #[serde(default)]
    #[validate(nested)]
    pub http: Vec<ManifestHttpTrigger>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestHttpTrigger {
    #[serde(default)]
    pub adapters: Vec<String>,
    #[serde(rename = "body-mode")]
    #[serde(default)]
    pub body_mode: Option<BodyMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[validate(length(min = 1_u64))]
    pub class: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub description: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub handler: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub id: Option<String>,
    #[serde(default)]
    pub methods: Vec<HttpMethod>,
    #[validate(length(min = 1_u64))]
    pub path: String,
}

impl ManifestHttpTrigger {
    #[inline]
    pub fn methods(&self) -> Vec<&str> {
        if self.methods.is_empty() {
            vec!["GET"]
        } else {
            self.methods
                .iter()
                .copied()
                .map(HttpMethod::as_str)
                .collect()
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestEnvironment {
    #[serde(default, serialize_with = "serialize_secrets")]
    #[validate(nested)]
    pub secrets: Vec<ManifestBinding>,
    #[serde(default)]
    #[validate(nested)]
    pub variables: Vec<ManifestBinding>,
}

#[derive(Debug, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestBinding {
    #[serde(default)]
    pub adapters: Vec<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub description: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub env: Option<String>,
    #[validate(length(min = 1_u64))]
    pub name: String,
    #[serde(default)]
    pub value: Option<String>,
}

impl ManifestBinding {
    fn applies_to_adapter(&self, adapter: &str) -> bool {
        if self.adapters.is_empty() {
            return true;
        }
        self.adapters
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(adapter))
    }

    fn env_key(&self) -> String {
        self.env.clone().unwrap_or_else(|| self.name.clone())
    }
}

#[derive(Clone, Debug)]
pub struct ResolvedEnvironmentBinding {
    pub description: Option<String>,
    pub env: String,
    pub name: String,
    pub value: Option<String>,
}

impl ResolvedEnvironmentBinding {
    fn from_manifest(binding: &ManifestBinding) -> Self {
        Self {
            name: binding.name.clone(),
            description: binding.description.clone(),
            env: binding.env_key(),
            value: binding.value.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ResolvedEnvironment {
    pub secrets: Vec<ResolvedEnvironmentBinding>,
    pub variables: Vec<ResolvedEnvironmentBinding>,
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
#[validate(schema(function = "validate_manifest_adapter"))]
pub struct ManifestAdapter {
    #[serde(default)]
    #[validate(nested)]
    pub adapter: ManifestAdapterDefinition,
    #[serde(default)]
    #[validate(nested)]
    pub build: ManifestAdapterBuild,
    /// `ClientInfo` declarations for Cloudflare or Spin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_info: Option<ManifestAdapterClientInfo>,
    #[serde(default)]
    #[validate(nested)]
    pub commands: ManifestAdapterCommands,
    /// Deploy-time identifiers returned by cloud CLIs and persisted in
    /// `edgezero.toml` so teammates' `provision --local` can regenerate
    /// adapter manifests with real ids. See spec §"Where durable
    /// identifiers live".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[validate(nested)]
    pub deployed: Option<ManifestAdapterDeployed>,
    /// Geo selection for native Axum or authenticated-IP Spin KV lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[validate(nested)]
    pub geo: Option<ManifestAdapterGeo>,
    /// Axum JA4 source selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ja4: Option<ManifestAdapterJa4>,
    /// Catch-all for any sub-table other than the canonical ones
    /// (`adapter`, `build`, `client_info`, `commands`, `deployed`, `geo`, `ja4`, `logging`, `records`). The pre-rewrite
    /// `[adapters.<name>.stores.*]` tables land here and are rejected by
    /// `validate_manifest_adapter` with the migration-guide message.
    #[serde(flatten)]
    pub legacy: BTreeMap<String, toml::Value>,
    #[serde(default)]
    #[validate(nested)]
    pub logging: ManifestLoggingConfig,
    /// Cloudflare Durable Object record-store declarations (`[adapters.cloudflare.records]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub records: Option<ManifestAdapterRecords>,
}

/// `[adapters.cloudflare.records]`.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestAdapterRecords {
    /// Optional Durable Object namespace binding name in `wrangler.toml`.
    /// Defaults to [`DEFAULT_CLOUDFLARE_RECORD_BINDING`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
    /// Logical `[stores.kv]` IDs backed by Cloudflare SQLite Durable Object
    /// shards rather than Workers KV.
    #[serde(default)]
    pub ids: Vec<String>,
}

impl ManifestAdapterRecords {
    /// Returns the configured Durable Object binding name, or
    /// [`DEFAULT_CLOUDFLARE_RECORD_BINDING`] when omitted.
    #[must_use]
    #[inline]
    pub fn resolved_binding(&self) -> &str {
        self.binding
            .as_deref()
            .unwrap_or(DEFAULT_CLOUDFLARE_RECORD_BINDING)
    }
}

/// Deploy-time identifiers returned by cloud CLIs and persisted
/// in `edgezero.toml` so teammates' `provision --local` can
/// regenerate adapter manifests with real ids. See spec
/// §"Where durable identifiers live".
#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestAdapterDeployed {
    /// Primary namespace ids, keyed by logical
    /// `[stores.kv]` / `[stores.config]` id (Cloudflare only).
    #[serde(default)]
    pub kv_namespaces: BTreeMap<String, String>,
    /// Preview-namespace ids, keyed by the SAME logical id.
    /// Separate map so a legal store id like `sessions_preview`
    /// cannot collide with a sibling-suffix convention.
    #[serde(default)]
    pub preview_kv_namespaces: BTreeMap<String, String>,
    /// Fastly compute service id returned by `fastly compute deploy`.
    #[serde(default)]
    pub service_id: Option<String>,
}

impl ManifestAdapterDeployed {
    /// Scalar field names in this schema. Consumed by the CLI writeback
    /// path to reject adapter-emitted unknown scalar keys before they
    /// land in `edgezero.toml`. Adding a new scalar field to the struct
    /// above REQUIRES adding it here — the two arrays live in the same
    /// impl block deliberately so the coupling is unmissable.
    pub const SCALAR_FIELDS: &'static [&'static str] = &["service_id"];

    /// Sub-table field names in this schema. Same rule as
    /// [`Self::SCALAR_FIELDS`].
    pub const SUB_TABLE_FIELDS: &'static [&'static str] =
        &["kv_namespaces", "preview_kv_namespaces"];

    /// Return the names of fields that are populated (non-empty
    /// map, or `Some` value). Used by the CLI to cross-check
    /// against `Adapter::deployed_fields` — but the mapping of
    /// field-to-adapter lives in the adapter crates, NOT here.
    /// Adding a new field to this struct requires adding a matching
    /// arm below.
    #[inline]
    #[must_use]
    pub fn populated_fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if !self.kv_namespaces.is_empty() {
            out.push("kv_namespaces");
        }
        if !self.preview_kv_namespaces.is_empty() {
            out.push("preview_kv_namespaces");
        }
        if self.service_id.is_some() {
            out.push("service_id");
        }
        out
    }
}

/// `[adapters.cloudflare.client_info]` or `[adapters.spin.client_info]`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestAdapterClientInfo {
    /// Operator declaration that visitors reach the managed entrypoint directly.
    ///
    /// On Cloudflare it also declares that service bindings do not reach the
    /// entrypoint; on Spin, that the host sets `spin-client-addr` to the visitor's
    /// socket. The runtime cannot verify either. Defaults to off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_ingress: Option<bool>,
}

impl ManifestAdapterClientInfo {
    /// Whether the direct-ingress declaration is on.
    #[inline]
    #[must_use]
    pub const fn direct_ingress(self) -> bool {
        matches!(self.direct_ingress, Some(true))
    }
}

/// `[adapters.axum.ja4]`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestAdapterJa4 {
    /// JA4 source. Absent keeps the existing environment-configured behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<ManifestJa4Source>,
}

/// A JA4 source an Axum deployment selects in its manifest.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum ManifestJa4Source {
    /// `CloudFront-Viewer-JA4-Fingerprint` from a peer the protected `CloudFront` Geo path admits.
    #[serde(rename = "protected-cloudfront")]
    ProtectedCloudFront,
}

/// `[adapters.axum.geo]` or `[adapters.spin.geo]`. Each key is a default that the matching
/// `EDGEZERO__ADAPTER__GEO__*` variable overrides at startup, so deployment-only
/// values such as ALB networks can stay out of the compiled manifest. The
/// merged selection is validated before native serving or Spin request dispatch.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize, Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
#[validate(schema(function = "validate_manifest_adapter_geo"))]
pub struct ManifestAdapterGeo {
    /// ALB peer networks admitted as the protected `CloudFront` source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alb_peer_cidrs: Option<Vec<String>>,
    /// Spin variable containing the expected ingress credential, never the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_variable: Option<String>,
    /// Aggregate per-request KV lookup deadline in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lookup_timeout_ms: Option<u32>,
    /// Count of concurrent lookups allowed to start on this instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_in_flight: Option<usize>,
    /// Header carrying the origin credential that the ALB checks; `EdgeZero` removes it before
    /// application code while geo is selected. Never the credential value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_credential_header_name: Option<String>,
    /// Atomic generation and manifest digest pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ManifestGeoProvider>,
    /// Reader provenance required by this listener's deployment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_ip: Option<String>,
    /// Declared logical KV binding, not a backend resource name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_id: Option<String>,
}

impl ManifestAdapterGeo {
    /// Whether any KV-specific settings were supplied.
    #[inline]
    #[must_use]
    pub fn has_kv_fields(&self) -> bool {
        self.store_id.is_some()
            || self.pin.is_some()
            || self.reader_ip.is_some()
            || self.lookup_timeout_ms.is_some()
            || self.max_in_flight.is_some()
    }
    /// Whether the selection includes fields unsupported by Spin.
    #[inline]
    #[must_use]
    pub fn has_unsupported_spin_fields(&self) -> bool {
        self.alb_peer_cidrs.is_some()
            || self.origin_credential_header_name.is_some()
            || self.max_in_flight.is_some()
            || self.provider == Some(ManifestGeoProvider::CloudFront)
    }
}

/// Geo provider an Axum or Spin deployment selects.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ManifestGeoProvider {
    #[serde(rename = "cloudfront")]
    CloudFront,
    Kv,
    Off,
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
#[validate(schema(function = "validate_manifest_adapter_definition"))]
pub struct ManifestAdapterDefinition {
    /// Outbound-host allow-list emitted into the synthesised Spin
    /// manifest as `[component.<id>].allowed_outbound_hosts`.
    ///
    /// Only Spin accepts this option. When absent, provisioning emits the
    /// canonical `[capabilities.outbound].hosts` policy (HTTPS wildcard by
    /// default). An explicit list must have the same HTTP host set; additional
    /// non-HTTP Spin hosts are preserved. Unsupported adapters reject even an
    /// explicitly empty list. Scaffold and clean-clone provisioning use the
    /// same policy.
    #[serde(default)]
    pub allowed_outbound_hosts: Option<Vec<String>>,
    /// Whether config `push` / `diff` targets the platform's CLOUD store
    /// rather than the local emulator store. Currently only the Spin adapter
    /// reads it: `true` routes `config push`/`diff --adapter spin` to Fermyon
    /// Cloud key-value (`spin cloud key-value ...`); unset/`false` uses the
    /// local `SQLite` store. Other adapters reject the option unless they
    /// declare ownership, including an explicit `false`. Replaces the old heuristic that inferred cloud
    /// from the `[adapters.spin.commands].deploy` string, which the
    /// hard-cutoff manifest no longer emits.
    #[serde(default)]
    pub cloud: Option<bool>,
    /// Spin component id, when the adapter's `manifest` (`spin.toml`) declares
    /// more than one `[component.*]`. Read by `provision` and
    /// `config push`; ignored at runtime. `config validate --strict`
    /// requires it when `spin.toml` declares multiple components.
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub component: Option<String>,
    #[serde(rename = "crate")]
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub crate_path: Option<String>,
    /// Bind address for the adapter server (e.g. `"0.0.0.0"` or `"127.0.0.1"`).
    ///
    /// Stored as a raw string so validation can be deferred until bind-address
    /// resolution, where environment-variable overrides and fallback behavior
    /// are applied consistently (see [`crate::addr::resolve_bind_addr`]).
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub host: Option<String>,
    /// Catch-all for any field other than the declared ones above. The
    /// portable manifest has no per-adapter runtime tuning surface, so an
    /// unknown key under `[adapters.<name>.adapter]` is rejected at load
    /// time rather than silently ignored.
    #[serde(flatten)]
    pub legacy: BTreeMap<String, toml::Value>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub manifest: Option<String>,
    /// Port for the adapter server.
    #[serde(default)]
    pub port: Option<u16>,
}

impl ManifestAdapterDefinition {
    /// Extension options explicitly present in this definition. The registered
    /// adapter declares which of these structural fields it implements.
    #[must_use]
    #[inline]
    pub fn configured_option_fields(&self) -> Vec<&'static str> {
        let mut fields = Vec::new();
        if self.allowed_outbound_hosts.is_some() {
            fields.push("allowed_outbound_hosts");
        }
        if self.cloud.is_some() {
            fields.push("cloud");
        }
        fields
    }
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestAdapterBuild {
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub profile: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub target: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestAdapterCommands {
    /// Per-project override for `edgezero auth login --adapter <name>`.
    /// `None` (the default) means "use the adapter's built-in
    /// command" — `wrangler login`, `fastly profile create`, etc.
    #[serde(default, rename = "auth-login")]
    #[validate(length(min = 1_u64))]
    pub auth_login: Option<String>,
    /// Per-project override for `edgezero auth logout --adapter <name>`.
    #[serde(default, rename = "auth-logout")]
    #[validate(length(min = 1_u64))]
    pub auth_logout: Option<String>,
    /// Per-project override for `edgezero auth status --adapter <name>`.
    #[serde(default, rename = "auth-status")]
    #[validate(length(min = 1_u64))]
    pub auth_status: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub build: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub deploy: Option<String>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub serve: Option<String>,
}

// ---------------------------------------------------------------------------
// Stores
// ---------------------------------------------------------------------------

/// Top-level `[stores]` section.
///
/// `deny_unknown_fields` catches typos like `[stores.secret]` (vs.
/// the correct `[stores.secrets]`) at manifest load time. Without
/// it, a typo passes parsing silently — the runtime sees no
/// declaration for that kind and the app starts without a wired
/// store. The known declarations (`StoreDeclaration` itself,
/// adapter sections, etc.) already reject legacy fields below this
/// level, so adding the rejection HERE seals the only remaining
/// silent-typo path.
#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct ManifestStores {
    #[serde(default)]
    #[validate(nested)]
    pub config: Option<StoreDeclaration>,
    #[serde(default)]
    #[validate(nested)]
    pub kv: Option<StoreDeclaration>,
    #[serde(default)]
    #[validate(nested)]
    pub secrets: Option<StoreDeclaration>,
}

/// Portable `[stores.<kind>]` declaration.
///
/// Declares logical store ids only — the portable fact that "this app uses a
/// KV/config/secrets store called `<id>`". No platform names, no per-adapter
/// tuning. Platform-specific runtime config (store names, tuning) is supplied
/// out of band; in this interim model a store's name resolves to its logical
/// [`StoreDeclaration::default_id`].
#[derive(Debug, Deserialize, Serialize, Validate)]
#[non_exhaustive]
#[validate(schema(function = "validate_store_declaration"))]
pub struct StoreDeclaration {
    /// Logical default store id. Required when `ids.len() > 1`; when there is
    /// exactly one id it resolves to `ids[0]`.
    #[serde(default)]
    pub default: Option<String>,
    /// Logical store ids — non-empty (enforced in validation, not by serde, so
    /// a legacy manifest is rejected with the migration-guide message rather
    /// than a bare "missing field `ids`" parse error).
    #[serde(default)]
    pub ids: Vec<String>,
    /// Any field other than `ids` / `default` — the pre-rewrite store schema
    /// (`name`, `enabled`, `adapters`, `defaults`) lands here and is rejected
    /// with a migration-guide message during validation.
    #[serde(flatten)]
    pub legacy: BTreeMap<String, toml::Value>,
}

impl StoreDeclaration {
    /// Resolve the default logical store id (the explicit `default`, else the
    /// first declared id).
    #[must_use]
    #[inline]
    pub fn default_id(&self) -> &str {
        self.default
            .as_deref()
            .or_else(|| self.ids.first().map(String::as_str))
            .unwrap_or("")
    }
}

// ---------------------------------------------------------------------------
// Logging (unchanged)
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize, Validate)]
#[non_exhaustive]
pub struct ManifestLogging {
    #[serde(flatten)]
    #[validate(nested)]
    pub adapters: BTreeMap<String, ManifestLoggingConfig>,
}

#[derive(Debug, Default, Deserialize, Serialize, Clone, Validate)]
#[non_exhaustive]
pub struct ManifestLoggingConfig {
    #[serde(default)]
    pub echo_stdout: Option<bool>,
    #[serde(default)]
    #[validate(length(min = 1_u64))]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub level: Option<LogLevel>,
}

#[derive(Debug, Clone)]
pub struct ResolvedLoggingConfig {
    pub echo_stdout: Option<bool>,
    pub endpoint: Option<String>,
    pub level: LogLevel,
}

impl Default for ResolvedLoggingConfig {
    #[inline]
    fn default() -> Self {
        Self {
            level: LogLevel::Info,
            endpoint: None,
            echo_stdout: None,
        }
    }
}

impl ResolvedLoggingConfig {
    fn from_manifest(cfg: &ManifestLoggingConfig) -> Self {
        let mut resolved = Self::default();
        if let Some(level) = cfg.level {
            resolved.level = level;
        }
        if let Some(endpoint) = cfg.endpoint.as_ref() {
            resolved.endpoint = Some(endpoint.clone());
        }
        if let Some(echo_stdout) = cfg.echo_stdout {
            resolved.echo_stdout = Some(echo_stdout);
        }
        resolved
    }
}

impl ManifestLoggingConfig {
    fn is_specified(&self) -> bool {
        self.level.is_some() || self.endpoint.is_some() || self.echo_stdout.is_some()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum HttpMethod {
    Delete,
    Get,
    Head,
    Options,
    Patch,
    Post,
    Put,
}

impl HttpMethod {
    #[must_use]
    #[inline]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Delete => "DELETE",
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Patch => "PATCH",
            Self::Post => "POST",
            Self::Put => "PUT",
        }
    }
}

// Serde's `Deserialize` trait has an optional `deserialize_in_place` method
// that defaults to `*place = Self::deserialize(deserializer)?`. For these
// small Copy/clone enums there is nothing to gain from spelling out an
// override — the default already does exactly the right thing.
#[expect(
    clippy::missing_trait_methods,
    reason = "default deserialize_in_place is identical to what we would write manually"
)]
impl<'de> Deserialize<'de> for HttpMethod {
    #[inline]
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        match value.trim().to_ascii_uppercase().as_str() {
            "GET" => Ok(Self::Get),
            "POST" => Ok(Self::Post),
            "PUT" => Ok(Self::Put),
            "DELETE" => Ok(Self::Delete),
            "PATCH" => Ok(Self::Patch),
            "OPTIONS" => Ok(Self::Options),
            "HEAD" => Ok(Self::Head),
            other => Err(DeError::custom(format!(
                "unsupported HTTP method `{other}`"
            ))),
        }
    }
}

impl serde::Serialize for HttpMethod {
    #[inline]
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum BodyMode {
    Buffered,
    Stream,
}

// Serde's `Deserialize` trait has an optional `deserialize_in_place` method
// that defaults to `*place = Self::deserialize(deserializer)?`. For these
// small Copy/clone enums there is nothing to gain from spelling out an
// override — the default already does exactly the right thing.
#[expect(
    clippy::missing_trait_methods,
    reason = "default deserialize_in_place is identical to what we would write manually"
)]
impl<'de> Deserialize<'de> for BodyMode {
    #[inline]
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        match value.trim().to_ascii_lowercase().as_str() {
            "buffered" => Ok(Self::Buffered),
            "stream" => Ok(Self::Stream),
            other => Err(DeError::custom(format!("unsupported body mode `{other}`"))),
        }
    }
}

impl serde::Serialize for BodyMode {
    #[inline]
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(match self {
            Self::Buffered => "buffered",
            Self::Stream => "stream",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
#[non_exhaustive]
pub enum LogLevel {
    Debug,
    Error,
    #[default]
    Info,
    Off,
    Trace,
    Warn,
}

impl LogLevel {
    #[must_use]
    #[inline]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
            Self::Off => "off",
        }
    }
}

impl From<LogLevel> for LevelFilter {
    #[inline]
    fn from(level: LogLevel) -> Self {
        match level {
            LogLevel::Trace => LevelFilter::Trace,
            LogLevel::Debug => LevelFilter::Debug,
            LogLevel::Info => LevelFilter::Info,
            LogLevel::Warn => LevelFilter::Warn,
            LogLevel::Error => LevelFilter::Error,
            LogLevel::Off => LevelFilter::Off,
        }
    }
}

// Serde's `Deserialize` trait has an optional `deserialize_in_place` method
// that defaults to `*place = Self::deserialize(deserializer)?`. For these
// small Copy/clone enums there is nothing to gain from spelling out an
// override — the default already does exactly the right thing.
#[expect(
    clippy::missing_trait_methods,
    reason = "default deserialize_in_place is identical to what we would write manually"
)]
impl<'de> Deserialize<'de> for LogLevel {
    #[inline]
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        match value.trim().to_ascii_lowercase().as_str() {
            "trace" => Ok(Self::Trace),
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            "off" => Ok(Self::Off),
            other => Err(DeError::custom(format!(
                "logging level must be trace, debug, info, warn, error, or off (got `{other}`)"
            ))),
        }
    }
}

impl serde::Serialize for LogLevel {
    #[inline]
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

fn resolve_identity_store<'manifest>(
    explicit: Option<&'manifest str>,
    declaration: Option<&'manifest StoreDeclaration>,
) -> Option<&'manifest str> {
    let stores = declaration?;
    match explicit {
        Some(id) => stores
            .ids
            .iter()
            .any(|declared| declared == id)
            .then_some(id),
        None => Some(stores.default_id()).filter(|id| !id.is_empty()),
    }
}

/// Whether `name` is a valid client identity name: 1 to 64 characters of
/// `[a-z0-9-]`, not starting or ending with `-`.
///
/// Derived entry names such as `<name>.certificate` are then valid Fastly
/// secret names and config keys.
#[inline]
#[must_use]
pub fn is_valid_client_identity_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_CLIENT_IDENTITY_NAME_LEN
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}
/// Canonicalizes one outbound host declaration into atomic scheme/host/port entries.
///
/// # Errors
/// Returns [`HostParseError`] when `entry` is outside the manifest host grammar.
#[inline]
pub fn canonicalize_outbound_host(entry: &str) -> Result<Vec<AtomicHost>, HostParseError> {
    if entry.is_empty() {
        return Err(HostParseError::Empty);
    }
    if entry.chars().any(char::is_whitespace) {
        return Err(HostParseError::Whitespace);
    }
    if entry == "*" {
        return Ok(vec![
            AtomicHost {
                host: HostPat::Any,
                port: Port::Any,
                scheme: Scheme::Http,
            },
            AtomicHost {
                host: HostPat::Any,
                port: Port::Any,
                scheme: Scheme::Https,
            },
        ]);
    }

    let (scheme, authority) = parse_scheme(entry)?;
    if authority.is_empty() {
        return Err(HostParseError::MissingAuthority);
    }
    if authority.contains('@') {
        return Err(HostParseError::UserinfoNotAllowed);
    }
    if authority.contains('/') {
        return Err(HostParseError::PathNotAllowed);
    }
    if authority.contains('?') {
        return Err(HostParseError::QueryNotAllowed);
    }
    if authority.contains('#') {
        return Err(HostParseError::FragmentNotAllowed);
    }
    if !authority.is_ascii() {
        return Err(HostParseError::NonAsciiHost);
    }

    let (host, port) = parse_authority(authority, scheme)?;
    Ok(vec![AtomicHost { host, port, scheme }])
}

/// Canonicalizes the complete outbound host declaration into a sorted, duplicate-free list.
///
/// An absent declaration retains Spin's HTTPS-only wildcard default.
///
/// # Errors
/// Returns [`HostParseError`] when any declared host is outside the portable host grammar.
#[inline]
pub fn canonicalize_outbound_hosts(
    hosts: Option<&[String]>,
) -> Result<Vec<String>, HostParseError> {
    let mut canonical = BTreeSet::new();
    match hosts {
        Some(entries) => {
            for entry in entries {
                for host in canonicalize_outbound_host(entry)? {
                    canonical.insert(host.render_spin_host());
                }
            }
        }
        None => {
            canonical.insert(String::from("https://*:*"));
        }
    }
    Ok(canonical.into_iter().collect())
}

/// Serialize a `[[environment.secrets]]` list without exposing `value`.
/// Secret bindings share `ManifestBinding` with variables, whose `value`
/// is safe to emit; secret values must never appear in manifest output.
fn serialize_secrets<S>(secrets: &[ManifestBinding], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    use serde::ser::SerializeSeq as _;

    #[derive(Serialize)]
    struct RedactedBinding {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        adapters: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        env: Option<String>,
        name: String,
        // `value` intentionally omitted.
    }

    let mut seq = serializer.serialize_seq(Some(secrets.len()))?;
    for binding in secrets {
        seq.serialize_element(&RedactedBinding {
            adapters: binding.adapters.clone(),
            description: binding.description.clone(),
            env: binding.env.clone(),
            name: binding.name.clone(),
        })?;
    }
    seq.end()
}

fn resolve_root_path(path: &Path, cwd: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if parent.as_os_str().is_empty() => cwd.to_path_buf(),
        Some(parent) if parent.is_relative() => cwd.join(parent),
        Some(parent) => parent.to_path_buf(),
        None => cwd.to_path_buf(),
    }
}

fn deserialize_manifest(contents: &str) -> Result<Manifest, io::Error> {
    let value: toml::Value = toml::from_str(contents)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    reject_misplaced_capabilities(&value)
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidData, message))?;
    // Deserialize from the source, not `value`, so type errors keep their line and column.
    toml::from_str(contents).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

#[must_use]
pub(crate) fn is_reserved_capabilities_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("capabilities")
}

fn parse_authority(authority: &str, scheme: Scheme) -> Result<(HostPat, Port), HostParseError> {
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((address, remainder)) = bracketed.split_once(']') else {
            return Err(HostParseError::InvalidHost);
        };
        let ipv6 = Ipv6Addr::from_str(address).map_err(|_error| HostParseError::InvalidHost)?;
        let port = if remainder.is_empty() {
            Port::Exact(scheme.default_port())
        } else if let Some(raw_port) = remainder.strip_prefix(':') {
            parse_port(raw_port)?
        } else {
            return Err(HostParseError::InvalidHost);
        };
        return Ok((HostPat::Exact(format!("[{ipv6}]")), port));
    }

    if authority.contains(['[', ']']) || authority.matches(':').count() > 1 {
        return Err(HostParseError::InvalidHost);
    }
    let (raw_host, raw_port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let host = parse_host_pattern(raw_host)?;
    let port = raw_port.map_or(Ok(Port::Exact(scheme.default_port())), parse_port)?;
    Ok((host, port))
}

fn parse_host_pattern(host: &str) -> Result<HostPat, HostParseError> {
    if host == "*" {
        return Ok(HostPat::Any);
    }
    if host.contains('*') {
        let Some(suffix) = host.strip_prefix("*.") else {
            return Err(HostParseError::InvalidWildcard);
        };
        if suffix.contains('*') || !is_valid_dns_name(suffix) {
            return Err(if suffix.contains('*') {
                HostParseError::InvalidWildcard
            } else {
                HostParseError::InvalidHost
            });
        }
        return Ok(HostPat::WildcardSubdomain(suffix.to_ascii_lowercase()));
    }
    if !is_valid_dns_name(host) {
        return Err(HostParseError::InvalidHost);
    }
    Ok(HostPat::Exact(host.to_ascii_lowercase()))
}

fn parse_port(port: &str) -> Result<Port, HostParseError> {
    if port == "*" {
        return Ok(Port::Any);
    }
    if !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(HostParseError::InvalidPort);
    }
    let parsed_port = port
        .parse::<u16>()
        .map_err(|_error| HostParseError::InvalidPort)?;
    if parsed_port == 0 {
        return Err(HostParseError::InvalidPort);
    }
    Ok(Port::Exact(parsed_port))
}

fn parse_scheme(entry: &str) -> Result<(Scheme, &str), HostParseError> {
    let Some((raw_scheme, authority)) = entry.split_once("://") else {
        return Ok((Scheme::Https, entry));
    };
    let parsed_scheme = if raw_scheme.eq_ignore_ascii_case("http") {
        Scheme::Http
    } else if raw_scheme.eq_ignore_ascii_case("https") {
        Scheme::Https
    } else {
        return Err(HostParseError::InvalidScheme);
    };
    Ok((parsed_scheme, authority))
}

fn is_valid_dns_name(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

fn validate_capabilities_disjoint(
    capabilities: &ManifestCapabilities,
) -> Result<(), ValidationError> {
    let mut required = BTreeSet::new();
    if capabilities
        .required
        .iter()
        .any(|capability| !required.insert(capability.as_str()))
    {
        return Err(ValidationError::new("capability_required_duplicate"));
    }

    let mut optional = BTreeSet::new();
    if capabilities
        .optional
        .iter()
        .any(|capability| !optional.insert(capability.as_str()))
    {
        return Err(ValidationError::new("capability_optional_duplicate"));
    }
    if required
        .iter()
        .any(|capability| optional.contains(capability))
    {
        return Err(ValidationError::new("capability_required_optional_overlap"));
    }
    Ok(())
}

fn validate_client_identity_names(
    identities: &BTreeMap<String, ClientIdentityDeclaration>,
) -> Result<(), ValidationError> {
    if let Some(name) = identities
        .keys()
        .find(|name| !is_valid_client_identity_name(name))
    {
        let mut error = ValidationError::new("client_identity_name");
        error.message = Some(
            format!(
                "client identity `{name}` must be 1 to {MAX_CLIENT_IDENTITY_NAME_LEN} characters of \
                 [a-z0-9-], not starting or ending with `-`"
            )
            .into(),
        );
        return Err(error);
    }
    Ok(())
}

fn validate_manifest_client_identity_stores(manifest: &Manifest) -> Result<(), ValidationError> {
    let stores = &manifest.stores;
    for (name, identity) in &manifest.capabilities.outbound.client_identities {
        for (kind, explicit, declaration) in [
            (
                "secret-store",
                identity.secret_store.as_deref(),
                stores.secrets.as_ref(),
            ),
            (
                "config-store",
                identity.config_store.as_deref(),
                stores.config.as_ref(),
            ),
        ] {
            let Some(id) = explicit else { continue };
            let declared = declaration.is_some_and(|declared_stores| {
                declared_stores.ids.iter().any(|declared| declared == id)
            });
            if !declared {
                let mut error = ValidationError::new("client_identity_unknown_store");
                error.message = Some(
                    format!(
                        "client identity `{name}` names {kind} `{id}`, which is not declared in \
                         [stores.{}]",
                        if kind == "secret-store" {
                            "secrets"
                        } else {
                            "config"
                        }
                    )
                    .into(),
                );
                return Err(error);
            }
        }
    }
    Ok(())
}

fn validate_outbound_hosts(hosts: &[String]) -> Result<(), ValidationError> {
    for host in hosts {
        if let Err(error) = canonicalize_outbound_host(host) {
            let mut validation_error = ValidationError::new("outbound_host");
            validation_error.message = Some(error.to_string().into());
            return Err(validation_error);
        }
    }
    Ok(())
}

pub(crate) fn reject_misplaced_capabilities(value: &toml::Value) -> Result<(), &'static str> {
    fn walk(value: &toml::Value, top_level: bool) -> Result<(), &'static str> {
        match value {
            toml::Value::Array(values) => {
                for array_value in values {
                    walk(array_value, false)?;
                }
            }
            toml::Value::Table(table) => {
                for (key, nested_value) in table {
                    if is_reserved_capabilities_key(key) && (!top_level || key != "capabilities") {
                        return Err(
                            "capabilities is reserved for the exact lowercase top-level table",
                        );
                    }
                    walk(nested_value, false)?;
                }
            }
            toml::Value::Boolean(_)
            | toml::Value::Datetime(_)
            | toml::Value::Float(_)
            | toml::Value::Integer(_)
            | toml::Value::String(_) => {}
        }
        Ok(())
    }

    walk(value, true)
}

fn reject_misplaced_capabilities_json(value: &serde_json::Value) -> Result<(), ()> {
    fn walk(value: &serde_json::Value, top_level: bool) -> Result<(), ()> {
        match value {
            serde_json::Value::Array(values) => {
                for array_value in values {
                    walk(array_value, false)?;
                }
            }
            serde_json::Value::Object(object) => {
                for (key, nested_value) in object {
                    if is_reserved_capabilities_key(key) && (!top_level || key != "capabilities") {
                        return Err(());
                    }
                    walk(nested_value, false)?;
                }
            }
            serde_json::Value::Bool(_)
            | serde_json::Value::Null
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
        Ok(())
    }

    walk(value, true)
}

/// Validates a single `[adapters.<name>.adapter]` block. The portable
/// manifest model lists the declared fields explicitly; an unknown key
/// would otherwise be silently dropped by serde, so we surface it as a
/// hard load error with the migration-guide pointer (consistent with the
/// hard-cutoff on `[stores.<kind>]` and `[adapters.<name>.<sub>]`).
fn validate_manifest_adapter_definition(
    definition: &ManifestAdapterDefinition,
) -> Result<(), ValidationError> {
    if !definition.legacy.is_empty() {
        let mut keys = definition.legacy.keys().cloned().collect::<Vec<_>>();
        keys.sort();
        let mut error = ValidationError::new("legacy_adapter_definition_schema");
        error.message = Some(
            format!(
                "unknown field(s) under `[adapters.<name>.adapter]`: {}. Supported fields are \
                 `allowed_outbound_hosts`, `cloud`, `component`, `crate`, `host`, \
                 `manifest`, `port`; CLI adapters validate option ownership -- see \
                 docs/guide/configuration.md#adapter-metadata",
                keys.join(", ")
            )
            .into(),
        );
        return Err(error);
    }
    Ok(())
}

fn validate_manifest_adapter_geo(geo: &ManifestAdapterGeo) -> Result<(), ValidationError> {
    let assertion = geo.alb_peer_cidrs.is_some() || geo.origin_credential_header_name.is_some();
    let kv = geo.has_kv_fields() || geo.credential_variable.is_some();
    if geo.provider == Some(ManifestGeoProvider::Off) && (assertion || kv) {
        let mut error = ValidationError::new("geo_off_with_policy");
        error.message = Some(
            "`[adapters.<name>.geo]` with `provider = \"off\"` must not set source policy fields"
                .into(),
        );
        return Err(error);
    }
    if (assertion && (kv || geo.provider == Some(ManifestGeoProvider::Kv)))
        || (kv && geo.provider == Some(ManifestGeoProvider::CloudFront))
    {
        let mut error = ValidationError::new("geo_mixed_provider_fields");
        error.message = Some("KV and CloudFront geo fields cannot be combined".into());
        return Err(error);
    }
    Ok(())
}

fn validate_manifest_adapter_geo_placement(manifest: &Manifest) -> Result<(), ValidationError> {
    for (name, adapter) in &manifest.adapters {
        let Some(geo) = &adapter.geo else { continue };
        if name.eq_ignore_ascii_case("axum") {
            if geo.credential_variable.is_some() {
                return Err(ValidationError::new("geo_spin_field_on_axum"));
            }
        } else if name.eq_ignore_ascii_case("spin") {
            if geo.has_unsupported_spin_fields() {
                return Err(ValidationError::new("geo_unsupported_spin_fields"));
            }
        } else {
            let mut error = ValidationError::new("geo_adapter_unsupported");
            error.message = Some(
                format!(
                    "`[adapters.{name}.geo]` is not supported; only Axum selects geo from CloudFront; Spin supports KV, \
                     other adapters use their platform's geo"
                )
                .into(),
            );
            return Err(error);
        }
    }
    Ok(())
}

fn is_valid_wrangler_binding_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn validate_manifest_adapter_records(manifest: &Manifest) -> Result<(), ValidationError> {
    for (name, adapter) in &manifest.adapters {
        let Some(records) = adapter.records.as_ref() else {
            continue;
        };
        if !name.eq_ignore_ascii_case("cloudflare") {
            let mut error = ValidationError::new("records_adapter_unsupported");
            error.message = Some(
                format!(
                    "`[adapters.{name}.records]` is not supported; only Cloudflare declares Durable Object record bindings"
                )
                .into(),
            );
            return Err(error);
        }
        if records.ids.is_empty() {
            let mut error = ValidationError::new("records_ids_empty");
            error.message = Some(
                "`[adapters.cloudflare.records].ids` must list at least one logical `[stores.kv]` id"
                    .into(),
            );
            return Err(error);
        }
        let declared_kv = manifest
            .stores
            .kv
            .as_ref()
            .map(|decl| decl.ids.as_slice())
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        for id in &records.ids {
            if !seen.insert(id.as_str()) {
                let mut error = ValidationError::new("records_ids_duplicate");
                error.message = Some(
                    format!("`[adapters.cloudflare.records].ids` lists `{id}` more than once")
                        .into(),
                );
                return Err(error);
            }
            if !declared_kv.iter().any(|kv_id| kv_id == id) {
                let mut error = ValidationError::new("records_id_undeclared");
                error.message = Some(
                    format!(
                        "`[adapters.cloudflare.records].ids` references `{id}`, which is not declared in `[stores.kv].ids`"
                    )
                    .into(),
                );
                return Err(error);
            }
        }
        if let Some(binding) = records.binding.as_deref()
            && !is_valid_wrangler_binding_name(binding)
        {
            let mut error = ValidationError::new("records_binding_invalid");
            error.message = Some(
                format!(
                    "`[adapters.cloudflare.records].binding` (`{binding}`) must be a non-empty ASCII Wrangler binding identifier (letters, digits, underscores; cannot start with a digit)"
                )
                .into(),
            );
            return Err(error);
        }
        let resolved_binding = records.resolved_binding();
        let collides_with_store = manifest
            .stores
            .kv
            .iter()
            .chain(manifest.stores.config.iter())
            .chain(manifest.stores.secrets.iter())
            .flat_map(|decl| decl.ids.iter())
            .any(|store_id| store_id == resolved_binding);
        let collides_with_env = manifest
            .environment
            .secrets
            .iter()
            .chain(&manifest.environment.variables)
            .any(|entry| {
                entry.applies_to_adapter(name)
                    && entry.env.as_deref().unwrap_or(&entry.name) == resolved_binding
            });
        if collides_with_store || collides_with_env {
            let mut error = ValidationError::new("records_binding_collision");
            error.message = Some(
                format!(
                    "`[adapters.cloudflare.records]` binding `{resolved_binding}` collides with a declared store id or environment binding"
                )
                .into(),
            );
            return Err(error);
        }
    }
    Ok(())
}

fn validate_manifest_adapter_client_metadata_placement(
    manifest: &Manifest,
) -> Result<(), ValidationError> {
    for (name, adapter) in &manifest.adapters {
        if adapter.client_info.is_some()
            && !name.eq_ignore_ascii_case("cloudflare")
            && !name.eq_ignore_ascii_case("spin")
        {
            let mut error = ValidationError::new("client_info_adapter_unsupported");
            error.message = Some(
                format!(
                    "`[adapters.{name}.client_info]` is not supported; only Cloudflare and Spin declare client-info ingress"
                )
                .into(),
            );
            return Err(error);
        }
        if adapter.ja4.is_some() && !name.eq_ignore_ascii_case("axum") {
            let mut error = ValidationError::new("ja4_adapter_unsupported");
            error.message = Some(
                format!("`[adapters.{name}.ja4]` is not supported; only Axum selects a JA4 source")
                    .into(),
            );
            return Err(error);
        }
    }
    Ok(())
}

/// Validates a single `[adapters.<name>]` block. The portable manifest model
/// has no per-adapter store / runtime tuning surface — all of that moved to
/// `EDGEZERO__*` env vars. The pre-rewrite
/// `[adapters.<name>.stores.<kind>]` tables and the legacy
/// `[adapters.<name>.adapter] runtime` block were silently ignored by the
/// deserializer before this hard-cutoff, so projects could carry over
/// stale entries without noticing.
fn validate_manifest_adapter(adapter: &ManifestAdapter) -> Result<(), ValidationError> {
    if !adapter.legacy.is_empty() {
        let mut keys = adapter.legacy.keys().cloned().collect::<Vec<_>>();
        keys.sort();
        let mut error = ValidationError::new("legacy_adapter_schema");
        error.message = Some(
            format!(
                "the pre-rewrite `[adapters.<name>.<key>]` subtables are no longer \
                 supported (offending field(s): {}); per-adapter store / runtime \
                 tuning moved to `EDGEZERO__*` env vars -- see \
                 docs/guide/manifest-store-migration.md",
                keys.join(", ")
            )
            .into(),
        );
        return Err(error);
    }
    Ok(())
}

/// Reject case-fold duplicate adapter names within `[adapters.*]` and
/// `[logging.*]` at manifest load time so case-insensitive lookups are never
/// ambiguous.
///
/// Pre-fix, an operator could declare BOTH `[adapters.fastly]` AND
/// `[adapters.Fastly]` in the same manifest. TOML treats them as
/// distinct keys, and the downstream code's mix of exact-case
/// `get()` and case-insensitive lookups would resolve them
/// inconsistently. Catch the collision once, at load time, instead
/// of leaving every consumer to decide which spelling wins.
fn validate_manifest_adapter_keys_case_unique(manifest: &Manifest) -> Result<(), ValidationError> {
    let mut seen_ci: BTreeMap<String, &String> = BTreeMap::new();
    for key in manifest.adapters.keys() {
        let folded = key.to_ascii_lowercase();
        if let Some(prior) = seen_ci.insert(folded.clone(), key) {
            let mut error = ValidationError::new("adapters_case_duplicate");
            error.message = Some(
                format!(
                    "manifest declares `[adapters.{prior}]` AND `[adapters.{key}]`, which differ only in case; adapter names are looked up case-insensitively at runtime so the two would alias to the same registry entry. Pick one spelling."
                )
                .into(),
            );
            return Err(error);
        }
    }

    seen_ci.clear();
    for key in manifest.logging.adapters.keys() {
        let folded = key.to_ascii_lowercase();
        if let Some(prior) = seen_ci.insert(folded, key) {
            let mut error = ValidationError::new("logging_adapters_case_duplicate");
            error.message = Some(
                format!(
                    "manifest declares `[logging.{prior}]` AND `[logging.{key}]`, which differ only in case; logging adapter names are matched case-insensitively. Pick one spelling."
                )
                .into(),
            );
            return Err(error);
        }
    }
    Ok(())
}

fn validate_manifest_fastly_logging(manifest: &Manifest) -> Result<(), ValidationError> {
    let effective = manifest
        .adapter_entry("fastly")
        .filter(|(_, adapter)| adapter.logging.is_specified())
        .map(|(name, adapter)| (name, &adapter.logging, true))
        .or_else(|| {
            manifest
                .logging
                .adapters
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("fastly"))
                .map(|(name, config)| (name, config, false))
        });
    let Some((name, config, per_adapter)) = effective else {
        return Ok(());
    };
    let Some(endpoint) = config.endpoint.as_deref() else {
        return Ok(());
    };
    let reason = if endpoint.is_empty() || endpoint.contains(['\n', ':']) {
        "endpoint name is malformed"
    } else if matches!(endpoint, "stdout" | "stderr") {
        "endpoint name is reserved"
    } else {
        return Ok(());
    };
    let field = if per_adapter {
        format!("adapters.{name}.logging")
    } else {
        format!("logging.{name}")
    };
    let mut error = ValidationError::new("fastly_logging_endpoint");
    error.message =
        Some(format!("[{field}].endpoint: invalid Fastly logging configuration; {reason}").into());
    Err(error)
}

/// Validates a single `[stores.<kind>]` declaration against the portable
/// schema.
///
/// Rejects the pre-rewrite store fields (`name`, `enabled`, `adapters`,
/// `defaults`) with an error pointing at the migration guide, and enforces the
/// `ids` / `default` invariants.
fn validate_store_declaration(declaration: &StoreDeclaration) -> Result<(), ValidationError> {
    if !declaration.legacy.is_empty() {
        let mut keys = declaration.legacy.keys().cloned().collect::<Vec<_>>();
        keys.sort();
        let mut error = ValidationError::new("legacy_store_schema");
        error.message = Some(
            format!(
                "the pre-rewrite `[stores.<kind>]` schema is no longer supported \
                 (offending field(s): {}); migrate to the portable `ids` / `default` \
                 form -- see docs/guide/manifest-store-migration.md",
                keys.join(", ")
            )
            .into(),
        );
        return Err(error);
    }

    if declaration.ids.is_empty() {
        let mut error = ValidationError::new("store_ids_empty");
        error.message =
            Some("`[stores.<kind>].ids` must declare at least one logical store id".into());
        return Err(error);
    }

    if let Some(blank) = declaration
        .ids
        .iter()
        .find(|id| id.trim().is_empty() || id.chars().any(char::is_control))
    {
        let mut error = ValidationError::new("store_id_blank");
        error.message = Some(
            format!(
                "`[stores.<kind>].ids` entries must be non-empty and printable \
                 (offending value: {blank:?})"
            )
            .into(),
        );
        return Err(error);
    }

    // Enforce a portable segment shape: each id is later used as
    // - an `EDGEZERO__STORES__<KIND>__<ID>__NAME` env-var path segment
    //   (`__` is the SEGMENT SEPARATOR, so an id containing `__` would
    //   make `<ID>__NAME` ambiguous);
    // - a filename component (e.g. axum's
    //   `.edgezero/local-config-<id>.json`, so `/` would escape the
    //   intended directory);
    // - a registry key and TOML table label.
    //
    // Permit only `[A-Za-z0-9_]` and reject `__` — strict enough to
    // be safe across all four consumers and POSIX-shell-exportable so
    // the `EDGEZERO__STORES__<KIND>__<ID>__KEY` env overrides work.
    // All ids in the scaffold and example suite already use this form
    // (`app_config`, `feature_flags`, `sessions`, …).
    if let Some(bad) = declaration.ids.iter().find(|id| {
        let chars_bad = id
            .chars()
            .any(|ch| !(ch.is_ascii_alphanumeric() || ch == '_'));
        let double_underscore = id.contains("__");
        chars_bad || double_underscore
    }) {
        let mut error = ValidationError::new("store_id_format");
        error.message = Some(
            format!(
                "`[stores.<kind>].ids` entry `{bad}` contains a character outside `[A-Za-z0-9_]`. Store ids must be POSIX-shell-exportable so the `EDGEZERO__STORES__<KIND>__<ID>__NAME` / `__KEY` env overrides work; hyphens and other characters are not permitted. Rename it (e.g. `feature-flags` → `feature_flags`)."
            )
            .into(),
        );
        return Err(error);
    }

    // Exact-duplicate check (preserved for the simple case).
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    if let Some(dup) = declaration.ids.iter().find(|id| !seen.insert(id.as_str())) {
        let mut error = ValidationError::new("store_id_duplicate");
        error.message = Some(format!("`[stores.<kind>].ids` contains duplicate id `{dup}`").into());
        return Err(error);
    }

    // Case-insensitive duplicate check: env-var lookup
    // (`EDGEZERO__STORES__<KIND>__<ID>__NAME` with `<ID>` upper-cased)
    // would alias `foo` and `FOO`, and several downstream consumers
    // lower-case segments before lookup. Reject ASCII case-only
    // duplicates so the operator sees a manifest error instead of
    // silent shadowing at runtime.
    let mut seen_ci: BTreeSet<String> = BTreeSet::new();
    if let Some(dup_ci) = declaration
        .ids
        .iter()
        .find(|id| !seen_ci.insert(id.to_ascii_lowercase()))
    {
        let mut error = ValidationError::new("store_id_case_duplicate");
        error.message = Some(
            format!(
                "`[stores.<kind>].ids` contains case-insensitive duplicate id `{dup_ci}`; ids must be unique under ASCII case-folding because `EDGEZERO__STORES__<KIND>__<ID>__NAME` env-var lookup upper-cases the id and several downstream consumers lower-case it again. Pick distinct names."
            )
            .into(),
        );
        return Err(error);
    }

    if declaration.ids.len() > 1 && declaration.default.is_none() {
        let mut error = ValidationError::new("store_default_required");
        error.message = Some(
            "`default` is required when `[stores.<kind>]` declares more than one id \
             -- see docs/guide/manifest-store-migration.md"
                .into(),
        );
        return Err(error);
    }

    if let Some(default) = declaration.default.as_deref()
        && !declaration.ids.iter().any(|id| id == default)
    {
        let mut error = ValidationError::new("store_default_unknown");
        error.message =
            Some(format!("`default` (`{default}`) must be one of the declared `ids`").into());
        return Err(error);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process;
    use tempfile::{NamedTempFile, tempdir, tempdir_in};

    const SAMPLE: &str = r#"
[app]
name = "demo"
entry = "crates/demo-core"

[[triggers.http]]
path = "/"
methods = ["GET"]
handler = "demo::root"

[[triggers.http]]
path = "/echo"
methods = ["POST"]
handler = "demo::echo"

[environment]

[[environment.variables]]
name = "API_BASE_URL"
value = "https://example.com"
adapters = ["fastly"]

[[environment.secrets]]
name = "API_TOKEN"
env = "APP_TOKEN"
"#;

    #[test]
    fn buffered_response_content_length_capability_round_trip() {
        let name = "buffered-response-content-length";
        let capability: Capability =
            serde_json::from_value(serde_json::json!(name)).expect("buffered framing capability");
        assert_eq!(capability.as_str(), name);
        assert_eq!(
            serde_json::to_value(capability).expect("serialize capability"),
            serde_json::json!(name)
        );
    }

    #[test]
    fn outbound_image_optimizer_capability_round_trip() {
        let name = "outbound-image-optimizer";
        let capability: Capability = serde_json::from_value(serde_json::json!(name)).unwrap();
        assert_eq!(capability, Capability::OutboundImageOptimizer);
        assert_eq!(capability.as_str(), name);
        assert_eq!(
            serde_json::to_value(capability).unwrap(),
            serde_json::json!(name)
        );
    }

    #[test]
    fn outbound_connect_timeout_capability_round_trip() {
        let name = "outbound-connect-timeout";
        let capability: Capability =
            serde_json::from_value(serde_json::json!(name)).expect("connect timeout capability");
        assert_eq!(capability.as_str(), name);
        assert_eq!(
            serde_json::to_value(capability).unwrap(),
            serde_json::json!(name)
        );
        for disposition in ["required", "optional"] {
            let source = format!("[capabilities]\n{disposition} = [\"{name}\"]\n");
            let loader = ManifestLoader::try_load_from_str(&source).expect("connect manifest");
            let serialized = toml::to_string(loader.manifest()).unwrap();
            let reparsed = ManifestLoader::try_load_from_str(&serialized).unwrap();
            let declared = &reparsed.manifest().capabilities;
            let (selected, other) = if disposition == "required" {
                (&declared.required, &declared.optional)
            } else {
                (&declared.optional, &declared.required)
            };
            assert_eq!(selected, &[capability]);
            assert!(other.is_empty(), "{other:?}");
        }
    }

    #[test]
    fn outbound_redirect_following_capability_round_trip() {
        let name = "outbound-redirect-following";
        let capability: Capability =
            serde_json::from_value(serde_json::json!(name)).expect("redirect capability");
        assert_eq!(capability, Capability::OutboundRedirectFollowing);
        assert_eq!(capability.as_str(), name);
        assert_eq!(
            serde_json::to_value(capability).expect("serialize redirect capability"),
            serde_json::json!(name)
        );
        for disposition in ["required", "optional"] {
            let source = format!("[capabilities]\n{disposition} = [\"{name}\"]\n");
            let loader = ManifestLoader::try_load_from_str(&source).expect("redirect manifest");
            let serialized = toml::to_string(loader.manifest()).expect("serialize manifest");
            let reparsed = ManifestLoader::try_load_from_str(&serialized).expect("round trip");
            let declared = &reparsed.manifest().capabilities;
            let (selected, other) = if disposition == "required" {
                (&declared.required, &declared.optional)
            } else {
                (&declared.optional, &declared.required)
            };
            assert_eq!(selected, &[capability]);
            assert!(other.is_empty(), "{other:?}");
        }
    }

    #[test]
    fn provider_failure_diagnostics_capability_round_trip() {
        let name = "outbound-failure-diagnostics";
        let capability: Capability =
            serde_json::from_value(serde_json::json!(name)).expect("diagnostic capability");
        assert_eq!(capability.as_str(), name);
        assert_eq!(
            serde_json::to_value(capability).unwrap(),
            serde_json::json!(name)
        );

        for disposition in ["required", "optional"] {
            let source = format!("[capabilities]\n{disposition} = [\"{name}\"]\n");
            let loader = ManifestLoader::try_load_from_str(&source).expect("diagnostic manifest");
            let serialized = toml::to_string(loader.manifest()).expect("serialize manifest");
            let reparsed = ManifestLoader::try_load_from_str(&serialized).expect("round trip");
            let declared = &reparsed.manifest().capabilities;
            let (selected, other) = if disposition == "required" {
                (&declared.required, &declared.optional)
            } else {
                (&declared.optional, &declared.required)
            };
            assert_eq!(selected, &[capability]);
            assert!(other.is_empty(), "{other:?}");
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the exhaustive capability parse-and-validation table is clearer in one test"
    )]
    fn capability_manifest_rejects_unknown_duplicate_and_overlap() {
        let source = r#"
[capabilities]
required = [
    "after-response-tasks",
    "buffered-response-content-length",
    "config-read-allocation-bounds",
    "config-read-deadlines",
    "inbound-read-deadlines",
    "ingress-admission",
    "ingress-admission-abort",
    "lazy-streamed-response-passthrough",
    "outbound-authority-override",
    "outbound-batch-cancellation",
    "outbound-batch-completion-order",
    "outbound-batch-slot-isolation",
    "outbound-cache-bypass",
    "outbound-client-identity",
    "outbound-complete-resource-accounting",
    "outbound-connect-timeout",
    "outbound-deadlines",
    "outbound-failure-diagnostics",
    "outbound-flexible-phase-budget",
    "outbound-header-fidelity",
    "outbound-http",
    "outbound-image-optimizer",
    "outbound-redirect-following",
    "raw-ingress-framing-validation",
    "raw-ingress-head-limits",
    "response-egress-abort",
    "response-egress-backpressure",
    "response-egress-completion",
    "response-write-deadlines",
    "streamed-upload-deadlines",
]
optional = []

[capabilities.outbound]
hosts = ["*", "HTTPS://Example.COM", "api.example.com:8443"]
"#;
        let loader = ManifestLoader::try_load_from_str(source).expect("capability manifest");
        let expected = [
            Capability::AfterResponseTasks,
            Capability::BufferedResponseContentLength,
            Capability::ConfigReadAllocationBounds,
            Capability::ConfigReadDeadlines,
            Capability::InboundReadDeadlines,
            Capability::IngressAdmission,
            Capability::IngressAdmissionAbort,
            Capability::LazyStreamedResponsePassthrough,
            Capability::OutboundAuthorityOverride,
            Capability::OutboundBatchCancellation,
            Capability::OutboundBatchCompletionOrder,
            Capability::OutboundBatchSlotIsolation,
            Capability::OutboundCacheBypass,
            Capability::OutboundClientIdentity,
            Capability::OutboundCompleteResourceAccounting,
            Capability::OutboundConnectTimeout,
            Capability::OutboundDeadlines,
            Capability::OutboundFailureDiagnostics,
            Capability::OutboundFlexiblePhaseBudget,
            Capability::OutboundHeaderFidelity,
            Capability::OutboundHttp,
            Capability::OutboundImageOptimizer,
            Capability::OutboundRedirectFollowing,
            Capability::RawIngressFramingValidation,
            Capability::RawIngressHeadLimits,
            Capability::ResponseEgressAbort,
            Capability::ResponseEgressBackpressure,
            Capability::ResponseEgressCompletion,
            Capability::ResponseWriteDeadlines,
            Capability::StreamedUploadDeadlines,
        ];
        assert_eq!(loader.manifest().capabilities.required, expected);
        assert!(
            loader.manifest().capabilities.optional.is_empty(),
            "{:?}",
            loader.manifest().capabilities.optional
        );
        assert_eq!(
            loader.manifest().capabilities.outbound.hosts.as_deref(),
            Some(
                ["*", "HTTPS://Example.COM", "api.example.com:8443"]
                    .map(String::from)
                    .as_slice()
            )
        );
        for (capability, expected_name) in expected.iter().zip([
            "after-response-tasks",
            "buffered-response-content-length",
            "config-read-allocation-bounds",
            "config-read-deadlines",
            "inbound-read-deadlines",
            "ingress-admission",
            "ingress-admission-abort",
            "lazy-streamed-response-passthrough",
            "outbound-authority-override",
            "outbound-batch-cancellation",
            "outbound-batch-completion-order",
            "outbound-batch-slot-isolation",
            "outbound-cache-bypass",
            "outbound-client-identity",
            "outbound-complete-resource-accounting",
            "outbound-connect-timeout",
            "outbound-deadlines",
            "outbound-failure-diagnostics",
            "outbound-flexible-phase-budget",
            "outbound-header-fidelity",
            "outbound-http",
            "outbound-image-optimizer",
            "outbound-redirect-following",
            "raw-ingress-framing-validation",
            "raw-ingress-head-limits",
            "response-egress-abort",
            "response-egress-backpressure",
            "response-egress-completion",
            "response-write-deadlines",
            "streamed-upload-deadlines",
        ]) {
            assert_eq!(capability.as_str(), expected_name);
        }

        let serialized = toml::to_string(loader.manifest()).expect("serialize manifest");
        let reparsed = ManifestLoader::try_load_from_str(&serialized).expect("round trip");
        assert_eq!(reparsed.manifest().capabilities.required, expected);
        assert_eq!(
            reparsed.manifest().capabilities.outbound.hosts.as_deref(),
            loader.manifest().capabilities.outbound.hosts.as_deref()
        );

        for invalid in [
            "[capabilities]\nrequired = [\"outbound-retries\"]\n",
            "[capabilities]\nrequired = [\"Outbound-Http\"]\n",
            "[capabilities]\nrequire = [\"outbound-http\"]\n",
            "[capabilities.outbound]\nhost = [\"*\"]\n",
            "[capabilites]\nrequired = [\"outbound-http\"]\n",
            "[capability]\nrequired = [\"outbound-http\"]\n",
            "[custom]\nvalue = true\n",
            "[capabilities]\nrequired = [\"outbound-http\", \"outbound-http\"]\n",
            "[capabilities]\noptional = [\"outbound-http\", \"outbound-http\"]\n",
            "[capabilities]\nrequired = [\"outbound-http\"]\noptional = [\"outbound-http\"]\n",
            "[capabilities.outbound]\nhosts = []\n",
        ] {
            assert!(
                ManifestLoader::try_load_from_str(invalid).is_err(),
                "manifest unexpectedly accepted: {invalid}"
            );
        }
    }

    #[test]
    fn client_identities_parse_resolve_and_round_trip() {
        let source = r#"
[capabilities.outbound.client-identities.prebid-server]
secret-store = "keys"
config-store = "certs"

[capabilities.outbound.client-identities.defaulted]

[stores.secrets]
ids = ["default", "keys"]
default = "default"

[stores.config]
ids = ["app_config", "certs"]
default = "app_config"
"#;
        let loader = ManifestLoader::try_load_from_str(source).expect("identity manifest");
        let manifest = loader.manifest();
        let identities = &manifest.capabilities.outbound.client_identities;
        assert_eq!(identities.len(), 2);

        let explicit = &identities["prebid-server"];
        assert_eq!(
            explicit.resolved_secret_store(&manifest.stores),
            Some("keys")
        );
        assert_eq!(
            explicit.resolved_config_store(&manifest.stores),
            Some("certs")
        );
        let defaulted = &identities["defaulted"];
        assert_eq!(
            defaulted.resolved_secret_store(&manifest.stores),
            Some("default")
        );
        assert_eq!(
            defaulted.resolved_config_store(&manifest.stores),
            Some("app_config")
        );

        let serialized = toml::to_string(manifest).expect("serialize identity manifest");
        let reparsed = ManifestLoader::try_load_from_str(&serialized).expect("round trip");
        assert_eq!(
            &reparsed.manifest().capabilities.outbound.client_identities,
            identities
        );
    }

    #[test]
    fn client_identities_need_no_stores_and_stay_out_of_empty_manifests() {
        let loader =
            ManifestLoader::try_load_from_str("[capabilities.outbound.client-identities.mtls]\n")
                .expect("identity without stores");
        let manifest = loader.manifest();
        let identity = &manifest.capabilities.outbound.client_identities["mtls"];
        assert_eq!(identity.resolved_secret_store(&manifest.stores), None);
        assert_eq!(identity.resolved_config_store(&manifest.stores), None);

        let without =
            ManifestLoader::try_load_from_str("[capabilities.outbound]\nhosts = [\"*\"]\n")
                .expect("manifest without identities");
        let serialized = toml::to_string(without.manifest()).expect("serialize");
        assert!(
            !serialized.contains("client-identities"),
            "an empty identity table must not change serialized manifests: {serialized}"
        );
    }

    #[test]
    fn client_identities_reject_invalid_names_stores_and_fields() {
        let too_long = format!(
            "[capabilities.outbound.client-identities.{}]\n",
            "a".repeat(MAX_CLIENT_IDENTITY_NAME_LEN + 1)
        );
        let invalid = [
            "[capabilities.outbound.client-identities.Upper]\n",
            "[capabilities.outbound.client-identities.-lead]\n",
            "[capabilities.outbound.client-identities.trail-]\n",
            "[capabilities.outbound.client-identities.under_score]\n",
            "[capabilities.outbound.client-identities.\"dot.ted\"]\n",
            "[capabilities.outbound.client-identities.\"\"]\n",
            too_long.as_str(),
            "[capabilities.outbound.client-identities.mtls]\nsecret-store = \"missing\"\n\
             [stores.secrets]\nids = [\"default\"]\n",
            "[capabilities.outbound.client-identities.mtls]\nsecret-store = \"default\"\n",
            "[capabilities.outbound.client-identities.mtls]\nconfig-store = \"missing\"\n\
             [stores.config]\nids = [\"app_config\"]\n",
            "[capabilities.outbound.client-identities.mtls]\ncertificate = \"pem\"\n",
            "[capabilities.outbound.client-identities.mtls]\nhosts = [\"https://a.example\"]\n",
        ];
        for source in invalid {
            assert!(
                ManifestLoader::try_load_from_str(source).is_err(),
                "manifest unexpectedly accepted: {source}"
            );
        }

        let longest = "a".repeat(MAX_CLIENT_IDENTITY_NAME_LEN);
        for valid in ["a", "prebid-server", "x9", longest.as_str()] {
            assert!(is_valid_client_identity_name(valid), "{valid}");
        }
    }

    #[test]
    fn atomic_host_permits_concrete_origins() {
        let entry = |source: &str| {
            canonicalize_outbound_host(source)
                .expect("allowlist entry")
                .remove(0)
        };

        let exact = entry("https://pbs.example.com");
        assert!(exact.permits(Scheme::Https, "pbs.example.com", 443));
        assert!(!exact.permits(Scheme::Https, "pbs.example.com", 8443));
        assert!(!exact.permits(Scheme::Http, "pbs.example.com", 443));
        assert!(!exact.permits(Scheme::Https, "other.example.com", 443));

        let any_port = entry("https://pbs.example.com:*");
        assert!(any_port.permits(Scheme::Https, "pbs.example.com", 8443));

        let wildcard = entry("https://*.example.com");
        assert!(wildcard.permits(Scheme::Https, "pbs.example.com", 443));
        assert!(wildcard.permits(Scheme::Https, "a.b.example.com", 443));
        assert!(!wildcard.permits(Scheme::Https, "example.com", 443));
        assert!(!wildcard.permits(Scheme::Https, "badexample.com", 443));

        let any = entry("https://*:*");
        assert!(any.permits(Scheme::Https, "anything.test", 1));
        assert!(!any.permits(Scheme::Http, "anything.test", 1));

        let ipv6 = entry("https://[::1]:8443");
        assert!(ipv6.permits(Scheme::Https, "[::1]", 8443));
        assert!(!ipv6.permits(Scheme::Https, "[::2]", 8443));
    }

    #[test]
    fn capability_manifest_rejects_reserved_key_at_every_depth_and_case() {
        let valid =
            ManifestLoader::try_load_from_str("[capabilities]\nrequired = [\"outbound-http\"]\n")
                .expect("exact lowercase top-level key");
        assert_eq!(
            valid.manifest().capabilities.required,
            [Capability::OutboundHttp]
        );

        let invalid = [
            "[Capabilities]\nrequired = []\n",
            "[CAPABILITIES]\nrequired = []\n",
            "[capabilitieS]\nrequired = []\n",
            "[app.capabilities]\nrequired = []\n",
            "[app.Capabilities]\nrequired = []\n",
            "[[triggers.http]]\npath = \"/\"\n[triggers.http.CAPABILITIES]\nrequired = []\n",
            "[[environment.variables]]\nname = \"X\"\n[environment.variables.capabilitieS]\nrequired = []\n",
            "[adapters.axum.build.cApAbIlItIeS]\nrequired = []\n",
            "[app]\nlayers = [{ capabilities = { required = [] } }]\n",
            "[app]\nlayers = [[{ CaPaBiLiTiEs = { required = [] } }]]\n",
            "[capabilities.outbound.capabilities]\nrequired = []\n",
        ];

        for source in invalid {
            assert!(
                ManifestLoader::try_load_from_str(source).is_err(),
                "reserved key unexpectedly accepted: {source}"
            );
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "the required grammar table keeps accepted and rejected cases together"
    )]
    fn outbound_host_grammar_table() {
        let label_63 = "a".repeat(63);
        let name_253 = format!(
            "{}.{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(61)
        );
        let accepted = [
            (
                "*".to_owned(),
                vec![
                    AtomicHost {
                        scheme: Scheme::Http,
                        host: HostPat::Any,
                        port: Port::Any,
                    },
                    AtomicHost {
                        scheme: Scheme::Https,
                        host: HostPat::Any,
                        port: Port::Any,
                    },
                ],
                vec!["http://*:*", "https://*:*"],
            ),
            (
                "*.example.com".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::WildcardSubdomain("example.com".to_owned()),
                    port: Port::Exact(443),
                }],
                vec!["https://*.example.com"],
            ),
            (
                "x:8443".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("x".to_owned()),
                    port: Port::Exact(8443),
                }],
                vec!["https://x:8443"],
            ),
            (
                "x:1".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("x".to_owned()),
                    port: Port::Exact(1),
                }],
                vec!["https://x:1"],
            ),
            (
                "x:65535".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("x".to_owned()),
                    port: Port::Exact(u16::MAX),
                }],
                vec!["https://x:65535"],
            ),
            (
                "https://x:443".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("x".to_owned()),
                    port: Port::Exact(443),
                }],
                vec!["https://x"],
            ),
            (
                "https://[::1]".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("[::1]".to_owned()),
                    port: Port::Exact(443),
                }],
                vec!["https://[::1]"],
            ),
            (
                "HTTP://[2001:0DB8::1]:80".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Http,
                    host: HostPat::Exact("[2001:db8::1]".to_owned()),
                    port: Port::Exact(80),
                }],
                vec!["http://[2001:db8::1]"],
            ),
            (
                "https://127.0.0.1".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("127.0.0.1".to_owned()),
                    port: Port::Exact(443),
                }],
                vec!["https://127.0.0.1"],
            ),
            (
                "xn--caf-dma.com".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("xn--caf-dma.com".to_owned()),
                    port: Port::Exact(443),
                }],
                vec!["https://xn--caf-dma.com"],
            ),
            (
                "HTTPS://Example.COM:*".to_owned(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact("example.com".to_owned()),
                    port: Port::Any,
                }],
                vec!["https://example.com:*"],
            ),
            (
                format!("https://{label_63}"),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact(label_63),
                    port: Port::Exact(443),
                }],
                vec![],
            ),
            (
                name_253.clone(),
                vec![AtomicHost {
                    scheme: Scheme::Https,
                    host: HostPat::Exact(name_253),
                    port: Port::Exact(443),
                }],
                vec![],
            ),
        ];

        for (entry, expected, rendered) in accepted {
            let actual = canonicalize_outbound_host(&entry).expect("accepted host");
            assert_eq!(actual, expected, "entry: {entry}");
            if !rendered.is_empty() {
                assert_eq!(
                    actual
                        .iter()
                        .map(AtomicHost::render_spin_host)
                        .collect::<Vec<_>>(),
                    rendered,
                    "entry: {entry}"
                );
                for host in &actual {
                    assert_eq!(
                        canonicalize_outbound_host(&host.render_spin_host()),
                        Ok(vec![host.clone()]),
                        "rendered host must parse to the same atomic"
                    );
                }
            }

            let source = format!("[capabilities.outbound]\nhosts = [{entry:?}]\n");
            ManifestLoader::try_load_from_str(&source).expect("manifest host validation");
        }

        let label_64 = "a".repeat(64);
        let name_254 = format!(
            "{}.{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(62)
        );
        let rejected = [
            (String::new(), HostParseError::Empty, "host entry is empty"),
            (
                " x".to_owned(),
                HostParseError::Whitespace,
                "whitespace is not allowed",
            ),
            (
                "x.com ".to_owned(),
                HostParseError::Whitespace,
                "whitespace is not allowed",
            ),
            (
                "x .com".to_owned(),
                HostParseError::Whitespace,
                "whitespace is not allowed",
            ),
            (
                "https:// x".to_owned(),
                HostParseError::Whitespace,
                "whitespace is not allowed",
            ),
            (
                "ftp://x".to_owned(),
                HostParseError::InvalidScheme,
                "scheme must be http or https",
            ),
            (
                "https://".to_owned(),
                HostParseError::MissingAuthority,
                "authority is required",
            ),
            (
                "https://u:p@x".to_owned(),
                HostParseError::UserinfoNotAllowed,
                "userinfo is not allowed",
            ),
            (
                "https://x/p".to_owned(),
                HostParseError::PathNotAllowed,
                "path is not allowed",
            ),
            (
                "https://x?q".to_owned(),
                HostParseError::QueryNotAllowed,
                "query is not allowed",
            ),
            (
                "https://x#f".to_owned(),
                HostParseError::FragmentNotAllowed,
                "fragment is not allowed",
            ),
            (
                "ex\u{20ac}ample.com".to_owned(),
                HostParseError::NonAsciiHost,
                "host must be ASCII",
            ),
            (
                "caf\u{e9}.com".to_owned(),
                HostParseError::NonAsciiHost,
                "host must be ASCII",
            ),
            (
                "ex*ample.com".to_owned(),
                HostParseError::InvalidWildcard,
                "wildcard is invalid",
            ),
            (
                "*.*.com".to_owned(),
                HostParseError::InvalidWildcard,
                "wildcard is invalid",
            ),
            (
                "a.*.com".to_owned(),
                HostParseError::InvalidWildcard,
                "wildcard is invalid",
            ),
            (
                "**.com".to_owned(),
                HostParseError::InvalidWildcard,
                "wildcard is invalid",
            ),
            (
                "-x.com".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "x-.com".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "x..com".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "x_y.com".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "x.com.".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (label_64, HostParseError::InvalidHost, "host is invalid"),
            (name_254, HostParseError::InvalidHost, "host is invalid"),
            (
                "https://[::g]".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://[:::1]".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://[12345::]".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://[1:2:3:4:5:6:7:8:9]".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://[::1".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://::1]".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://::1".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
            (
                "https://x:0".to_owned(),
                HostParseError::InvalidPort,
                "port must be * or 1..=65535",
            ),
            (
                "https://x:70000".to_owned(),
                HostParseError::InvalidPort,
                "port must be * or 1..=65535",
            ),
            (
                "https://x:abc".to_owned(),
                HostParseError::InvalidPort,
                "port must be * or 1..=65535",
            ),
            (
                "x:+443".to_owned(),
                HostParseError::InvalidPort,
                "port must be * or 1..=65535",
            ),
            (
                "https://x:".to_owned(),
                HostParseError::InvalidPort,
                "port must be * or 1..=65535",
            ),
            (
                "ftp:// x/p?q#f".to_owned(),
                HostParseError::Whitespace,
                "whitespace is not allowed",
            ),
            (
                "ftp://".to_owned(),
                HostParseError::InvalidScheme,
                "scheme must be http or https",
            ),
            (
                "https://u@x/p?q#f".to_owned(),
                HostParseError::UserinfoNotAllowed,
                "userinfo is not allowed",
            ),
            (
                "https://x/p?q#f".to_owned(),
                HostParseError::PathNotAllowed,
                "path is not allowed",
            ),
            (
                "https://x?q#f".to_owned(),
                HostParseError::QueryNotAllowed,
                "query is not allowed",
            ),
            (
                "https://x#caf\u{e9}".to_owned(),
                HostParseError::FragmentNotAllowed,
                "fragment is not allowed",
            ),
            (
                "caf\u{e9}*.com:0".to_owned(),
                HostParseError::NonAsciiHost,
                "host must be ASCII",
            ),
            (
                "ex*ample_.com:0".to_owned(),
                HostParseError::InvalidWildcard,
                "wildcard is invalid",
            ),
            (
                "x_y.com:0".to_owned(),
                HostParseError::InvalidHost,
                "host is invalid",
            ),
        ];

        for (entry, expected, message) in rejected {
            let error = canonicalize_outbound_host(&entry).expect_err("rejected host");
            assert_eq!(error, expected, "entry: {entry}");
            assert_eq!(error.to_string(), message, "entry: {entry}");
            assert!(!error.to_string().is_empty(), "{:?}", error.to_string());

            let source = format!("[capabilities.outbound]\nhosts = [{entry:?}]\n");
            assert!(
                ManifestLoader::try_load_from_str(&source).is_err(),
                "invalid manifest host accepted: {entry}"
            );
        }
    }

    #[test]
    fn outbound_host_default_is_https_only() {
        let loader = ManifestLoader::try_load_from_str("").expect("empty manifest");
        assert!(loader.manifest().capabilities.outbound.hosts.is_none());

        let absent = canonicalize_outbound_host("https://*:*").expect("https-only default");
        assert_eq!(
            absent,
            [AtomicHost {
                scheme: Scheme::Https,
                host: HostPat::Any,
                port: Port::Any,
            }]
        );
        assert_eq!(absent[0].render_spin_host(), "https://*:*");

        let explicit = canonicalize_outbound_host("*").expect("explicit wildcard");
        assert_eq!(explicit.len(), 2);
        assert_eq!(explicit[0].scheme, Scheme::Http);
        assert_eq!(explicit[1].scheme, Scheme::Https);
        assert!(explicit.iter().all(|host| host.port == Port::Any));
    }

    #[test]
    fn canonical_outbound_host_set_expands_defaults_and_normalizes_order() {
        assert_eq!(
            canonicalize_outbound_hosts(None).expect("absent default"),
            vec!["https://*:*".to_owned()]
        );

        let hosts = vec![
            "HTTPS://API.EXAMPLE.COM:443".to_owned(),
            "*".to_owned(),
            "api.example.com".to_owned(),
        ];
        assert_eq!(
            canonicalize_outbound_hosts(Some(&hosts)).expect("canonical hosts"),
            vec![
                "http://*:*".to_owned(),
                "https://*:*".to_owned(),
                "https://api.example.com".to_owned(),
            ]
        );
    }

    #[test]
    fn parse_manifest_sample() {
        let loader = ManifestLoader::load_from_str(SAMPLE);
        let manifest = loader.manifest();
        assert_eq!(manifest.triggers.http.len(), 2);
        assert_eq!(manifest.app.name.as_deref(), Some("demo"));
    }

    #[test]
    fn serializes_manifest_and_redacts_secret_values() {
        let toml = r#"
[app]
name = "t"
version = "0.1.0"
kind = "http"

[[triggers.http]]
id = "root"
path = "/"
methods = ["GET"]
handler = "t::handlers::root"

[[environment.variables]]
name = "LOG_LEVEL"
value = "info"

[[environment.secrets]]
name = "API_TOKEN"
value = "super-secret-value"
"#;
        let manifest: Manifest = toml::from_str(toml).unwrap();
        let json = serde_json::to_value(&manifest).unwrap();

        // [app] version/kind round-trip
        assert_eq!(json["app"]["version"], "0.1.0");
        assert_eq!(json["app"]["kind"], "http");
        // variables keep their value
        assert_eq!(json["environment"]["variables"][0]["value"], "info");
        // secrets NEVER expose value
        let secret = &json["environment"]["secrets"][0];
        assert_eq!(secret["name"], "API_TOKEN");
        assert!(
            secret.get("value").is_none(),
            "secret value must be redacted"
        );
        // Enums serialize to their wire strings, not Rust variant names.
        assert_eq!(json["triggers"]["http"][0]["methods"][0], "GET");
    }

    #[test]
    fn serializes_enums_with_wire_casing() {
        let toml = r#"
[app]
name = "t"

[[triggers.http]]
id = "r"
path = "/"
methods = ["POST"]
handler = "t::h::r"
body-mode = "buffered"

[logging.axum]
level = "info"
"#;
        let manifest: Manifest = toml::from_str(toml).unwrap();
        let json = serde_json::to_value(&manifest).unwrap();
        assert_eq!(json["triggers"]["http"][0]["methods"][0], "POST");
        // `body_mode` is serde-renamed to `body-mode` (manifest.rs:243), so the
        // serialized key is `body-mode`, NOT `body_mode`.
        assert_eq!(json["triggers"]["http"][0]["body-mode"], "buffered");
        assert_eq!(json["logging"]["axum"]["level"], "info");
    }

    #[test]
    fn try_load_from_str_rejects_invalid_toml() {
        let err = ManifestLoader::try_load_from_str("not a [valid manifest\n")
            .err()
            .expect("expected err");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(
            err.to_string().to_lowercase().contains("toml")
                || err.to_string().to_lowercase().contains("expected"),
            "expected toml-parse error message, got: {err}"
        );
    }

    #[test]
    fn try_load_from_str_rejects_failed_validation() {
        // `[stores.config]` requires a non-empty `ids` list; an empty list
        // trips `validator` and surfaces as InvalidData.
        let err = ManifestLoader::try_load_from_str(
            r#"
[app]
name = "demo"

[stores.config]
ids = []
"#,
        )
        .err()
        .expect("expected err");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn try_load_from_str_type_errors_carry_source_location() {
        let err = ManifestLoader::try_load_from_str(
            "[[triggers.http]]\npath = \"/a\"\n\n[[triggers.http]]\npath = \"/b\"\nmethods = [\"FETCH\"]\n",
        )
        .err()
        .expect("unknown method must fail to load");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let msg = err.to_string();
        assert!(msg.contains("line 6"), "error must locate the value: {msg}");
    }

    #[test]
    fn environment_resolves_for_adapters() {
        let loader = ManifestLoader::load_from_str(SAMPLE);
        let manifest = loader.manifest();

        let fastly = manifest.environment_for("fastly");
        assert_eq!(fastly.variables.len(), 1);
        assert_eq!(fastly.variables[0].env, "API_BASE_URL");
        assert_eq!(
            fastly.variables[0].value.as_deref(),
            Some("https://example.com")
        );
        assert_eq!(fastly.secrets.len(), 1);
        assert_eq!(fastly.secrets[0].env, "APP_TOKEN");

        let cloudflare = manifest.environment_for("cloudflare");
        assert!(cloudflare.variables.is_empty());
        assert_eq!(cloudflare.secrets.len(), 1);
        assert_eq!(cloudflare.secrets[0].env, "APP_TOKEN");

        let env = manifest.environment();
        assert_eq!(env.variables.len(), 1);
    }

    #[test]
    fn manifest_from_path_sets_root_for_absolute_parent() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("edgezero.toml");
        fs::write(&path, "").unwrap();

        let loader = ManifestLoader::from_path(&path).expect("manifest");
        assert_eq!(loader.manifest().root(), Some(dir.path()));
    }

    #[test]
    fn manifest_from_path_handles_relative_parent() {
        let cwd = env::current_dir().unwrap();
        let dir = tempdir_in(&cwd).unwrap();
        let path = dir.path().join("edgezero.toml");
        fs::write(&path, "").unwrap();

        let relative = path.strip_prefix(&cwd).unwrap().to_path_buf();
        let loader = ManifestLoader::from_path(&relative).expect("manifest");
        let expected = cwd.join(relative.parent().unwrap());
        assert_eq!(loader.manifest().root(), Some(expected.as_path()));
    }

    #[test]
    fn manifest_from_path_uses_cwd_for_empty_parent() {
        let cwd = env::current_dir().unwrap();
        let file = NamedTempFile::new_in(&cwd).unwrap();
        fs::write(file.path(), "").unwrap();
        let file_name = file.path().file_name().unwrap();
        let path = PathBuf::from(file_name);

        let loader = ManifestLoader::from_path(&path).expect("manifest");
        assert_eq!(loader.manifest().root(), Some(cwd.as_path()));
    }

    #[test]
    fn manifest_from_path_uses_cwd_when_parent_is_none() {
        let cwd = env::current_dir().unwrap();
        let file_name = format!("edgezero-test-manifest-{}.toml", process::id());
        let path = cwd.join(&file_name);
        fs::write(&path, "").unwrap();

        let loader = ManifestLoader::from_path(&PathBuf::from(&file_name)).expect("manifest");
        assert_eq!(loader.manifest().root(), Some(cwd.as_path()));

        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn manifest_from_path_reports_missing_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("missing.toml");

        let err = ManifestLoader::from_path(&path)
            .err()
            .expect("missing manifest");
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn manifest_from_path_reports_invalid_data() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("edgezero.toml");
        fs::write(&path, "[[triggers.http]]\npath = \"\"").unwrap();

        let err = ManifestLoader::from_path(&path)
            .err()
            .expect("invalid manifest");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn resolve_root_path_uses_cwd_when_parent_is_none() {
        let dir = tempdir().unwrap();
        let cwd = dir.path();
        let root = resolve_root_path(Path::new(""), cwd);
        assert_eq!(root, cwd);
    }

    #[test]
    fn manifest_from_path_reports_invalid_toml() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("edgezero.toml");
        fs::write(&path, "not = [").unwrap();

        let err = ManifestLoader::from_path(&path)
            .err()
            .expect("invalid manifest");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn log_level_converts_to_level_filter() {
        let cases = [
            (LogLevel::Trace, LevelFilter::Trace),
            (LogLevel::Debug, LevelFilter::Debug),
            (LogLevel::Info, LevelFilter::Info),
            (LogLevel::Warn, LevelFilter::Warn),
            (LogLevel::Error, LevelFilter::Error),
            (LogLevel::Off, LevelFilter::Off),
        ];

        for (level, expected) in cases {
            assert_eq!(log::LevelFilter::from(level), expected);
        }
    }

    // HttpMethod parsing tests
    #[test]
    fn http_method_parses_all_variants() {
        let manifest = r#"
[[triggers.http]]
path = "/get"
methods = ["GET"]

[[triggers.http]]
path = "/post"
methods = ["POST"]

[[triggers.http]]
path = "/put"
methods = ["PUT"]

[[triggers.http]]
path = "/delete"
methods = ["DELETE"]

[[triggers.http]]
path = "/patch"
methods = ["PATCH"]

[[triggers.http]]
path = "/options"
methods = ["OPTIONS"]

[[triggers.http]]
path = "/head"
methods = ["HEAD"]
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert_eq!(mfest.triggers.http.len(), 7);
        assert_eq!(mfest.triggers.http[0].methods(), vec!["GET"]);
        assert_eq!(mfest.triggers.http[1].methods(), vec!["POST"]);
        assert_eq!(mfest.triggers.http[2].methods(), vec!["PUT"]);
        assert_eq!(mfest.triggers.http[3].methods(), vec!["DELETE"]);
        assert_eq!(mfest.triggers.http[4].methods(), vec!["PATCH"]);
        assert_eq!(mfest.triggers.http[5].methods(), vec!["OPTIONS"]);
        assert_eq!(mfest.triggers.http[6].methods(), vec!["HEAD"]);
    }

    #[test]
    fn http_method_rejects_invalid_value() {
        let err = toml::from_str::<ManifestHttpTrigger>("path = \"/\"\nmethods = [\"FETCH\"]")
            .expect_err("invalid method");
        assert!(err.to_string().contains("unsupported HTTP method"));
    }

    #[test]
    fn http_method_rejects_non_string_value() {
        let err = toml::from_str::<ManifestHttpTrigger>("path = \"/\"\nmethods = [1]")
            .expect_err("invalid method");
        assert!(err.to_string().contains("invalid type"));
    }

    #[test]
    fn http_method_is_case_insensitive() {
        let manifest = r#"
[[triggers.http]]
path = "/test"
methods = ["get", "Post", "PUT"]
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert_eq!(mfest.triggers.http[0].methods(), vec!["GET", "POST", "PUT"]);
    }

    #[test]
    fn http_trigger_defaults_to_get() {
        let manifest = r#"
[[triggers.http]]
path = "/test"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert_eq!(mfest.triggers.http[0].methods(), vec!["GET"]);
    }

    // BodyMode parsing tests
    #[test]
    fn body_mode_parses_buffered() {
        let manifest = r#"
[[triggers.http]]
path = "/test"
body-mode = "buffered"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert_eq!(mfest.triggers.http[0].body_mode, Some(BodyMode::Buffered));
    }

    #[test]
    fn body_mode_parses_stream() {
        let manifest = r#"
[[triggers.http]]
path = "/test"
body-mode = "stream"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert_eq!(mfest.triggers.http[0].body_mode, Some(BodyMode::Stream));
    }

    #[test]
    fn body_mode_rejects_invalid_value() {
        let err = toml::from_str::<ManifestHttpTrigger>("path = \"/\"\nbody-mode = \"chunked\"")
            .expect_err("invalid body mode");
        assert!(err.to_string().contains("unsupported body mode"));
    }

    #[test]
    fn body_mode_rejects_non_string_value() {
        let err = toml::from_str::<ManifestHttpTrigger>("path = \"/\"\nbody-mode = 1")
            .expect_err("invalid body mode");
        assert!(err.to_string().contains("invalid type"));
    }

    // LogLevel parsing tests
    #[test]
    fn log_level_parses_all_variants() {
        let manifest = r#"
[logging.adapter1]
level = "trace"

[logging.adapter2]
level = "debug"

[logging.adapter3]
level = "info"

[logging.adapter4]
level = "warn"

[logging.adapter5]
level = "error"

[logging.adapter6]
level = "off"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert_eq!(
            mfest.logging_for("adapter1").unwrap().level,
            LogLevel::Trace
        );
        assert_eq!(
            mfest.logging_for("adapter2").unwrap().level,
            LogLevel::Debug
        );
        assert_eq!(mfest.logging_for("adapter3").unwrap().level, LogLevel::Info);
        assert_eq!(mfest.logging_for("adapter4").unwrap().level, LogLevel::Warn);
        assert_eq!(
            mfest.logging_for("adapter5").unwrap().level,
            LogLevel::Error
        );
        assert_eq!(mfest.logging_for("adapter6").unwrap().level, LogLevel::Off);
    }

    #[test]
    fn log_level_rejects_invalid_value() {
        let err = toml::from_str::<ManifestLoggingConfig>("level = \"loud\"")
            .expect_err("invalid log level");
        assert!(
            err.to_string()
                .contains("logging level must be trace, debug, info, warn, error, or off")
        );
    }

    #[test]
    fn log_level_rejects_non_string_value() {
        let err =
            toml::from_str::<ManifestLoggingConfig>("level = 123").expect_err("invalid log level");
        assert!(err.to_string().contains("invalid type"));
    }

    #[test]
    fn log_level_as_str() {
        assert_eq!(LogLevel::Trace.as_str(), "trace");
        assert_eq!(LogLevel::Debug.as_str(), "debug");
        assert_eq!(LogLevel::Info.as_str(), "info");
        assert_eq!(LogLevel::Warn.as_str(), "warn");
        assert_eq!(LogLevel::Error.as_str(), "error");
        assert_eq!(LogLevel::Off.as_str(), "off");
    }

    #[test]
    fn log_level_default_is_info() {
        assert_eq!(LogLevel::default(), LogLevel::Info);
    }

    // Logging configuration tests
    #[test]
    fn fastly_logging_endpoint_rejects_invalid_effective_names_with_the_declared_field() {
        for section in ["adapters.Fastly.logging", "logging.FASTLY"] {
            for endpoint in ["", "ts:log", "line\nbreak", "stdout", "stderr"] {
                let mut document = toml::Value::Table(toml::Table::new());
                let mut current = &mut document;
                for key in section.split('.') {
                    current = current
                        .as_table_mut()
                        .expect("section")
                        .entry(key.to_owned())
                        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
                }
                current.as_table_mut().expect("logging section").insert(
                    "endpoint".to_owned(),
                    toml::Value::String(endpoint.to_owned()),
                );
                let source = toml::to_string(&document).expect("valid TOML");
                let error = ManifestLoader::try_load_from_str(&source)
                    .err()
                    .expect("invalid effective Fastly endpoint must fail");
                let message = error.to_string();
                assert!(
                    message.contains(&format!("[{section}].endpoint")),
                    "{message}"
                );
                if !endpoint.is_empty() {
                    assert!(
                        !message.contains(endpoint),
                        "endpoint must not be echoed: {message}"
                    );
                }
            }
        }
    }

    #[test]
    fn fastly_logging_endpoint_preserves_whole_section_shadowing_and_other_adapters() {
        for override_section in [
            "level = \"off\"",
            "echo_stdout = false",
            "endpoint = \"valid_logs\"",
        ] {
            let source = format!(
                "[logging.FASTLY]\nendpoint = \"shadowed:invalid\"\n[adapters.Fastly.logging]\n{override_section}\n"
            );
            ManifestLoader::try_load_from_str(&source)
                .expect("specified section shadows global logging");
        }
        for section in ["", "[adapters.Fastly.logging]\n"] {
            let source = format!("[logging.FASTLY]\nendpoint = \"bad:inherited\"\n{section}");
            let error = ManifestLoader::try_load_from_str(&source)
                .err()
                .expect("global endpoint is effective");
            assert!(error.to_string().contains("[logging.FASTLY].endpoint"));
        }
        for endpoint in ["valid_logs", "STDOUT", "has space", "carriage\rreturn"] {
            let document = toml::toml! { [logging.fastly] endpoint = endpoint };
            ManifestLoader::try_load_from_str(&toml::to_string(&document).unwrap())
                .expect("no speculative name restrictions");
        }
        ManifestLoader::try_load_from_str(
            "[logging.axum]\nendpoint = \"https://logs.example.com\"\n",
        )
        .expect("Fastly rules must not affect other adapters");
    }

    #[test]
    fn fastly_logging_endpoint_accumulates_independent_manifest_errors() {
        for other in ["[app]\nname = \"\"\n", "[adapters.Axum]\n[adapters.axum]\n"] {
            let source = format!("[logging.fastly]\nendpoint = \"bad:logs\"\n{other}");
            let manifest: Manifest = toml::from_str(&source).expect("valid TOML");
            let errors = manifest.validate().expect_err("both validations must run");
            let message = errors.to_string();
            assert!(message.contains("[logging.fastly].endpoint"), "{message}");
            if other.starts_with("[app]") {
                assert!(
                    matches!(errors.errors().get("app"),
                        Some(validator::ValidationErrorsKind::Struct(app))
                            if app.field_errors().contains_key("name")),
                    "{errors:?}"
                );
            } else {
                assert!(
                    errors.field_errors().get("__all__").is_some_and(|items| {
                        items
                            .iter()
                            .any(|error| error.code == "adapters_case_duplicate")
                    }),
                    "{errors:?}"
                );
            }
        }
    }

    #[test]
    fn logging_or_default_returns_default_when_missing() {
        let manifest = r#"
[app]
name = "test"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let logging = mfest.logging_or_default("unknown");
        assert_eq!(logging.level, LogLevel::Info);
        assert!(logging.endpoint.is_none());
        assert!(logging.echo_stdout.is_none());
    }

    #[test]
    fn resolved_logging_config_applies_level() {
        let cfg = ManifestLoggingConfig {
            level: Some(LogLevel::Warn),
            ..Default::default()
        };
        let resolved = ResolvedLoggingConfig::from_manifest(&cfg);
        assert_eq!(resolved.level, LogLevel::Warn);
    }

    #[test]
    fn logging_config_with_endpoint_and_echo() {
        let manifest = r#"
[logging.axum]
level = "debug"
endpoint = "https://logs.example.com"
echo_stdout = true
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let logging = mfest.logging_for("axum").unwrap();
        assert_eq!(logging.level, LogLevel::Debug);
        assert_eq!(
            logging.endpoint.as_deref(),
            Some("https://logs.example.com")
        );
        assert_eq!(logging.echo_stdout, Some(true));
    }

    #[test]
    fn logging_lookup_matches_adapter_case_insensitively() {
        let manifest = r#"
[logging.Fastly]
level = "debug"
endpoint = "fastly_logs"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let logging = loader
            .manifest()
            .logging_for("fastly")
            .expect("lowercase adapter lookup must match mixed-case logging key");

        assert_eq!(logging.level, LogLevel::Debug);
        assert_eq!(logging.endpoint.as_deref(), Some("fastly_logs"));
    }

    #[test]
    fn adapter_logging_config_overrides_global() {
        let manifest = r#"
[adapters.fastly.logging]
level = "error"
endpoint = "fastly_logs"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let logging = mfest.logging_for("fastly").unwrap();
        assert_eq!(logging.level, LogLevel::Error);
        assert_eq!(logging.endpoint.as_deref(), Some("fastly_logs"));
    }

    #[test]
    fn adapter_logging_config_overrides_differently_cased_global_config() {
        let manifest = r#"
[adapters.fastly.logging]
level = "error"
endpoint = "adapter_logs"

[logging.FASTLY]
level = "debug"
endpoint = "global_logs"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let logging = loader
            .manifest()
            .logging_for("FASTLY")
            .expect("adapter logging must resolve regardless of lookup casing");

        assert_eq!(logging.level, LogLevel::Error);
        assert_eq!(logging.endpoint.as_deref(), Some("adapter_logs"));
    }

    #[test]
    fn manifest_rejects_case_fold_duplicate_logging_keys() {
        let manifest: Manifest = toml::from_str(
            "[logging.fastly]\nlevel = \"info\"\n[logging.Fastly]\nlevel = \"debug\"\n",
        )
        .expect("case-distinct TOML keys should parse");
        let error = manifest
            .validate()
            .expect_err("case-fold duplicate logging keys must fail validation");

        assert!(
            error.to_string().contains("case"),
            "error must call out the case collision: {error}"
        );
    }

    // Environment binding tests
    #[test]
    fn environment_binding_uses_env_key_when_specified() {
        let manifest = r#"
[[environment.variables]]
name = "MY_VAR"
env = "ACTUAL_ENV_KEY"
value = "some-value"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let env = mfest.environment_for("any-adapter");
        assert_eq!(env.variables[0].name, "MY_VAR");
        assert_eq!(env.variables[0].env, "ACTUAL_ENV_KEY");
        assert_eq!(env.variables[0].value.as_deref(), Some("some-value"));
    }

    #[test]
    fn environment_binding_defaults_env_to_name() {
        let manifest = r#"
[[environment.variables]]
name = "API_KEY"
value = "secret"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let env = mfest.environment_for("any-adapter");
        assert_eq!(env.variables[0].name, "API_KEY");
        assert_eq!(env.variables[0].env, "API_KEY");
    }

    #[test]
    fn environment_filters_by_adapter_case_insensitive() {
        let manifest = r#"
[[environment.variables]]
name = "VAR1"
value = "v1"
adapters = ["Fastly"]

[[environment.variables]]
name = "VAR2"
value = "v2"
adapters = ["cloudflare"]

[[environment.variables]]
name = "VAR3"
value = "v3"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();

        let fastly_env = mfest.environment_for("FASTLY");
        assert_eq!(fastly_env.variables.len(), 2); // VAR1 and VAR3
        assert!(fastly_env.variables.iter().any(|var| var.name == "VAR1"));
        assert!(fastly_env.variables.iter().any(|var| var.name == "VAR3"));

        let cf_env = mfest.environment_for("Cloudflare");
        assert_eq!(cf_env.variables.len(), 2); // VAR2 and VAR3
        assert!(cf_env.variables.iter().any(|var| var.name == "VAR2"));
        assert!(cf_env.variables.iter().any(|var| var.name == "VAR3"));
    }

    #[test]
    fn environment_binding_with_description() {
        let manifest = r#"
[[environment.secrets]]
name = "DB_PASSWORD"
description = "Database password for production"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let env = mfest.environment_for("any");
        assert_eq!(
            env.secrets[0].description.as_deref(),
            Some("Database password for production")
        );
    }

    // Adapter configuration tests
    #[test]
    fn adapter_build_config() {
        let manifest = r#"
[adapters.fastly.build]
target = "wasm32-wasip1"
profile = "release"
features = ["feature1", "feature2"]
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let adapter = &mfest.adapters["fastly"];
        assert_eq!(adapter.build.target.as_deref(), Some("wasm32-wasip1"));
        assert_eq!(adapter.build.profile.as_deref(), Some("release"));
        assert_eq!(adapter.build.features, vec!["feature1", "feature2"]);
    }

    #[test]
    fn adapter_commands_config() {
        let manifest = r#"
[adapters.fastly.commands]
build = "fastly compute build"
serve = "fastly compute serve"
deploy = "fastly compute deploy"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let adapter = &mfest.adapters["fastly"];
        assert_eq!(
            adapter.commands.build.as_deref(),
            Some("fastly compute build")
        );
        assert_eq!(
            adapter.commands.serve.as_deref(),
            Some("fastly compute serve")
        );
        assert_eq!(
            adapter.commands.deploy.as_deref(),
            Some("fastly compute deploy")
        );
    }

    #[test]
    fn adapter_definition_config() {
        let manifest = r#"
[adapters.fastly.adapter]
crate = "crates/fastly-adapter"
manifest = "fastly.toml"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        let adapter = &mfest.adapters["fastly"];
        assert_eq!(
            adapter.adapter.crate_path.as_deref(),
            Some("crates/fastly-adapter")
        );
        assert_eq!(adapter.adapter.manifest.as_deref(), Some("fastly.toml"));
    }

    // The manifest parser treats `[adapters.<name>.deployed]` as a
    // shared schema — it doesn't branch on the adapter name. These
    // tests name the fixture adapter `demo` so their coverage is
    // read as "the shared struct captures each field kind" rather
    // than "the parser knows about a specific adapter." Individual adapters read the field subset they use.

    #[test]
    fn adapter_deployed_block_captures_kv_namespace_maps() {
        let toml = r#"
        [app]
        name = "demo"

        [adapters.demo]
        [adapters.demo.adapter]
        crate = "crates/x"
        manifest = "crates/x/manifest.toml"
        [adapters.demo.deployed]
        kv_namespaces.sessions = "abc123"
        preview_kv_namespaces.sessions = "abc123_preview"
        "#;
        let manifest: Manifest = toml::from_str(toml).unwrap();
        manifest.validate().unwrap();
        let deployed = manifest.adapters["demo"].deployed.as_ref().unwrap();
        assert_eq!(deployed.kv_namespaces["sessions"], "abc123");
        assert_eq!(deployed.preview_kv_namespaces["sessions"], "abc123_preview");
        assert!(deployed.service_id.is_none());
    }

    #[test]
    fn adapter_deployed_block_captures_service_id() {
        let toml = r#"
        [app]
        name = "demo"

        [adapters.demo]
        [adapters.demo.adapter]
        crate = "crates/x"
        manifest = "crates/x/manifest.toml"
        [adapters.demo.deployed]
        service_id = "SVC1"
        "#;
        let manifest: Manifest = toml::from_str(toml).unwrap();
        manifest.validate().unwrap();
        assert_eq!(
            manifest.adapters["demo"]
                .deployed
                .as_ref()
                .unwrap()
                .service_id
                .as_deref(),
            Some("SVC1")
        );
    }

    #[test]
    fn adapter_deployed_block_rejects_unknown_field() {
        let toml = r#"
        [app]
        name = "demo"

        [adapters.demo]
        [adapters.demo.adapter]
        crate = "x"
        manifest = "x/manifest.toml"
        [adapters.demo.deployed]
        typo_field = "x"
        "#;
        let err = toml::from_str::<Manifest>(toml).unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    // Empty/minimal manifest tests
    #[test]
    fn empty_manifest_has_defaults() {
        let manifest = "";
        let loader = ManifestLoader::load_from_str(manifest);
        let mfest = loader.manifest();
        assert!(mfest.app.name.is_none());
        assert!(mfest.app.entry.is_none());
        assert!(mfest.triggers.http.is_empty());
        assert!(mfest.adapters.is_empty());
    }

    #[test]
    fn manifest_root_is_none_when_loaded_from_str() {
        let loader = ManifestLoader::load_from_str(SAMPLE);
        assert!(loader.manifest().root().is_none());
    }

    // HttpMethod as_str tests
    #[test]
    fn http_method_as_str_returns_uppercase() {
        assert_eq!(HttpMethod::Get.as_str(), "GET");
        assert_eq!(HttpMethod::Post.as_str(), "POST");
        assert_eq!(HttpMethod::Put.as_str(), "PUT");
        assert_eq!(HttpMethod::Delete.as_str(), "DELETE");
        assert_eq!(HttpMethod::Patch.as_str(), "PATCH");
        assert_eq!(HttpMethod::Options.as_str(), "OPTIONS");
        assert_eq!(HttpMethod::Head.as_str(), "HEAD");
    }

    // -- Portable store declarations ---------------------------------------

    #[test]
    fn store_declaration_round_trips() {
        let toml = r#"
[stores.kv]
ids = ["sessions", "cache"]
default = "sessions"

[stores.config]
ids = ["app_config"]

[stores.secrets]
ids = ["default"]
"#;
        let loader = ManifestLoader::load_from_str(toml);
        let stores = &loader.manifest().stores;

        let kv = stores.kv.as_ref().expect("kv declared");
        assert_eq!(kv.ids, ["sessions", "cache"]);
        assert_eq!(kv.default_id(), "sessions");

        let config = stores.config.as_ref().expect("config declared");
        assert_eq!(config.ids, ["app_config"]);
        assert_eq!(config.default_id(), "app_config");

        let secrets = stores.secrets.as_ref().expect("secrets declared");
        assert_eq!(secrets.default_id(), "default");
    }

    #[test]
    fn store_declaration_default_id_falls_back_to_first_id() {
        let loader = ManifestLoader::load_from_str("[stores.kv]\nids = [\"only\"]\n");
        let kv = loader.manifest().stores.kv.as_ref().expect("kv declared");
        assert!(kv.default.is_none());
        assert_eq!(kv.default_id(), "only");
    }

    #[test]
    fn store_declaration_empty_ids_fails_validation() {
        let manifest: Manifest = toml::from_str("[stores.kv]\nids = []\n").expect("should parse");
        assert!(
            manifest.validate().is_err(),
            "empty `ids` list should fail validation"
        );
    }

    #[test]
    fn store_declaration_blank_id_fails_validation() {
        for raw in [
            "[stores.kv]\nids = [\"\"]\n",
            "[stores.kv]\nids = [\"   \"]\n",
            "[stores.kv]\nids = [\"good\", \"\\n\"]\ndefault = \"good\"\n",
        ] {
            let manifest: Manifest = toml::from_str(raw).expect("should parse");
            let err = manifest
                .validate()
                .expect_err("blank/whitespace/control id should fail validation");
            assert!(
                err.to_string().contains("non-empty and printable"),
                "error should mention printable rule, got: {err}"
            );
        }
    }

    #[test]
    fn store_declaration_duplicate_id_fails_validation() {
        let manifest: Manifest = toml::from_str(
            "[stores.kv]\nids = [\"app_config\", \"app_config\"]\ndefault = \"app_config\"\n",
        )
        .expect("should parse");
        let err = manifest
            .validate()
            .expect_err("duplicate ids should fail validation");
        assert!(
            err.to_string().contains("duplicate id"),
            "error should mention duplicate, got: {err}"
        );
    }

    #[test]
    fn manifest_rejects_case_fold_duplicate_adapter_keys() {
        // Case-fold duplicate detection. `[adapters.xenon]`
        // and `[adapters.Xenon]` are distinct TOML keys but resolve
        // to the same `adapter_entry` lookup at runtime — reject at
        // load time so the case-insensitive lookup is never
        // ambiguous.
        //
        // Uses a synthetic adapter name (`xenon`) so the test
        // exercises the manifest validator without coupling to any
        // real adapter crate's identity.
        let manifest: Manifest =
            toml::from_str("[adapters.xenon]\n[adapters.Xenon]\n").expect("should parse");
        let err = manifest
            .validate()
            .expect_err("case-fold dup adapter keys must fail validation");
        assert!(
            err.to_string().contains("case"),
            "error must call out the case collision: {err}"
        );
    }

    #[test]
    fn manifest_adapter_entry_matches_case_insensitively_returning_canonical_key() {
        // Lookup helper used everywhere in the CLI: takes a name
        // and returns the manifest's spelling so error messages
        // surface the operator's exact text. Confirm the lookup
        // works for both upper-case AND mixed-case needles
        // against a lower-case stored key.
        //
        // Synthetic adapter name (`xenon`) keeps this manifest-
        // level test independent of any specific adapter crate.
        let manifest: Manifest = toml::from_str("[adapters.xenon]\n").expect("should parse");
        let (upper_match, _ignored_upper) = manifest
            .adapter_entry("XENON")
            .expect("uppercase needle must match");
        assert_eq!(upper_match, "xenon", "returns the manifest's spelling");
        let (mixed_match, _ignored_mixed) = manifest
            .adapter_entry("Xenon")
            .expect("mixed-case needle must match");
        assert_eq!(mixed_match, "xenon");
        assert!(
            manifest.adapter_entry("krypton").is_none(),
            "absent name returns None"
        );
    }

    #[test]
    fn manifest_stores_rejects_unknown_kind_at_parse_time() {
        // `deny_unknown_fields` on
        // ManifestStores catches typos like `[stores.secret]` (vs
        // the correct `[stores.secrets]`). Pre-fix, a typo passed
        // parsing silently and the runtime saw no secrets
        // declaration.
        let err = toml::from_str::<Manifest>("[stores.secret]\nids = [\"default\"]\n")
            .expect_err("unknown `secret` kind must fail at parse time");
        let msg = err.to_string();
        assert!(
            msg.contains("secret") && msg.contains("unknown field"),
            "error must call out the typo: {msg}"
        );
    }

    #[test]
    fn manifest_rejects_unknown_top_level_table() {
        let err = ManifestLoader::try_load_from_str(
            "[app]\nname = \"demo\"\n\n[deployment]\nregion = \"us-east\"\n",
        )
        .err()
        .expect("unknown top-level table must fail to load");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let msg = err.to_string();
        assert!(
            msg.contains("unknown field") && msg.contains("deployment"),
            "error must name the unknown top-level key: {msg}"
        );
    }

    #[test]
    fn store_declaration_rejects_id_with_path_separator() {
        // `foo/bar` would let the axum config writer create
        // `.edgezero/local-config-foo/bar.json`, which traverses
        // into a subdirectory. Reject at manifest load.
        let manifest: Manifest =
            toml::from_str("[stores.kv]\nids = [\"foo/bar\"]\n").expect("should parse");
        let err = manifest
            .validate()
            .expect_err("non-portable id `foo/bar` must fail validation");
        assert!(
            err.to_string().contains("[A-Za-z0-9_]"),
            "error must explain the charset rule: {err}"
        );
    }

    #[test]
    fn store_declaration_rejects_double_underscore_in_id() {
        // `foo__bar` would collide with `EDGEZERO__STORES__KV__FOO`
        // + segment `BAR__NAME` parsing on the env-overlay side.
        let manifest: Manifest =
            toml::from_str("[stores.kv]\nids = [\"foo__bar\"]\n").expect("should parse");
        let err = manifest
            .validate()
            .expect_err("`__` is reserved as the env-var segment separator");
        assert!(
            err.to_string().contains("POSIX") || err.to_string().contains("env"),
            "error must call out the env-export constraint: {err}"
        );
    }

    #[test]
    fn store_declaration_rejects_case_only_duplicates() {
        // `foo` and `FOO` upper-case to the same
        // `EDGEZERO__STORES__KV__FOO` env-var path; reject the
        // shadow at manifest load instead of letting one silently
        // win at runtime.
        let manifest: Manifest =
            toml::from_str("[stores.kv]\nids = [\"foo\", \"FOO\"]\ndefault = \"foo\"\n")
                .expect("should parse");
        let err = manifest
            .validate()
            .expect_err("ASCII case-folded duplicates must fail validation");
        assert!(
            err.to_string().contains("case-insensitive duplicate"),
            "error must call out the case-fold collision: {err}"
        );
    }

    #[test]
    fn store_declaration_accepts_portable_alphanumeric_ids() {
        // Sanity: the new format check doesn't accidentally reject
        // the canonical scaffold shapes — single underscore, mixed
        // case, digits.
        for ids in [
            "[\"app_config\"]",
            "[\"feature_flags\"]",
            "[\"appConfig\"]",
            "[\"v1\", \"v2\"]\ndefault = \"v1\"",
        ] {
            let toml = format!("[stores.kv]\nids = {ids}\n");
            let manifest: Manifest = toml::from_str(&toml).expect("should parse");
            manifest
                .validate()
                .unwrap_or_else(|err| panic!("portable ids must validate: {ids} -> {err}"));
        }
    }

    #[test]
    fn store_declaration_requires_default_with_multiple_ids() {
        let manifest: Manifest =
            toml::from_str("[stores.kv]\nids = [\"a\", \"b\"]\n").expect("should parse");
        let err = manifest
            .validate()
            .expect_err("missing `default` with >1 id should fail validation");
        assert!(
            err.to_string().contains("default"),
            "error should mention `default`, got: {err}"
        );
    }

    #[test]
    fn store_declaration_default_must_be_a_declared_id() {
        let manifest: Manifest =
            toml::from_str("[stores.kv]\nids = [\"a\", \"b\"]\ndefault = \"c\"\n")
                .expect("should parse");
        let err = manifest
            .validate()
            .expect_err("`default` outside `ids` should fail validation");
        assert!(
            err.to_string().contains("declared `ids`"),
            "error should explain the `default` constraint, got: {err}"
        );
    }

    #[test]
    fn legacy_store_schema_is_a_hard_load_error() {
        for legacy in [
            "[stores.kv]\nname = \"MY_KV\"\n",
            "[stores.config]\nids = [\"app_config\"]\n\n[stores.config.defaults]\nkey = \"value\"\n",
            "[stores.kv]\nids = [\"sessions\"]\n\n[stores.kv.adapters.spin]\nname = \"label\"\n",
            "[stores.secrets]\nids = [\"default\"]\nenabled = false\n",
        ] {
            let err = ManifestLoader::try_load_from_str(legacy)
                .err()
                .unwrap_or_else(|| panic!("legacy manifest must fail to load: {legacy}"));
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(
                err.to_string()
                    .contains("docs/guide/manifest-store-migration.md"),
                "legacy-schema error must reference the migration guide, got: {err}"
            );
        }
    }

    #[test]
    fn legacy_adapter_subtables_are_a_hard_load_error() {
        // Pre-rewrite manifests carried per-adapter store / runtime tuning
        // under `[adapters.<name>.<sub>]`. The portable model moved all of
        // that to `EDGEZERO__*` env vars; stale subtables left in a
        // migrated manifest must surface as a hard load error rather than
        // be silently ignored.
        for legacy in [
            // legacy per-adapter KV-store override (old [stores.kv.adapters.spin] hoisted)
            "[adapters.spin.stores.kv.default]\nname = \"EDGEZERO_KV\"\n",
            "[adapters.fastly.stores.config]\nname = \"app_config\"\n",
            "[adapters.cloudflare.stores.secrets.default]\nname = \"WORKER_SECRETS\"\n",
            // legacy runtime-tuning subtable under [adapters.axum]
            "[adapters.axum.runtime]\nthreads = 4\n",
        ] {
            let err = ManifestLoader::try_load_from_str(legacy)
                .err()
                .unwrap_or_else(|| panic!("legacy adapter subtable must fail to load: {legacy}"));
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert!(
                err.to_string()
                    .contains("docs/guide/manifest-store-migration.md"),
                "legacy adapter-subtable error must reference the migration guide, got: {err}"
            );
        }
    }

    #[test]
    fn axum_geo_table_loads_partial_defaults() {
        let loaded = ManifestLoader::try_load_from_str(
            "[adapters.axum.geo]\nprovider = \"cloudfront\"\norigin_credential_header_name = \"x-origin-verify\"\n",
        )
        .expect("axum geo table");
        let geo = loaded.manifest().adapters["axum"].geo.clone().expect("geo");
        assert_eq!(geo.provider, Some(ManifestGeoProvider::CloudFront));
        assert_eq!(geo.alb_peer_cidrs, None);
        assert_eq!(
            geo.origin_credential_header_name.as_deref(),
            Some("x-origin-verify")
        );
        // `app!` bakes the serialized manifest; the geo table must survive the round trip.
        let json: &'static str = Box::leak(
            serde_json::to_string(loaded.manifest())
                .expect("serialize")
                .into_boxed_str(),
        );
        let BakedManifest::Present(baked) = Manifest::from_baked_json(json) else {
            panic!("baked manifest with geo must load: {json}");
        };
        assert_eq!(baked.adapters["axum"].geo.as_ref(), Some(&geo));
        assert!(
            ManifestLoader::try_load_from_str("[adapters.axum]\n")
                .expect("no geo")
                .manifest()
                .adapters["axum"]
                .geo
                .is_none()
        );
    }

    #[test]
    fn client_metadata_tables_load_and_survive_baking() {
        let loaded = ManifestLoader::try_load_from_str(
            "[adapters.cloudflare.client_info]\ndirect_ingress = true\n\n[adapters.spin.client_info]\ndirect_ingress = false\n\n[adapters.axum.ja4]\nsource = \"protected-cloudfront\"\n",
        )
        .expect("client metadata tables");
        let manifest = loaded.manifest();
        let cloudflare = manifest.adapters["cloudflare"]
            .client_info
            .expect("cloudflare");
        assert!(cloudflare.direct_ingress());
        let spin = manifest.adapters["spin"].client_info.expect("spin");
        assert!(!spin.direct_ingress());
        assert_eq!(
            manifest.adapters["axum"].ja4.and_then(|ja4| ja4.source),
            Some(ManifestJa4Source::ProtectedCloudFront)
        );
        let json: &'static str = Box::leak(
            serde_json::to_string(manifest)
                .expect("serialize")
                .into_boxed_str(),
        );
        let BakedManifest::Present(baked) = Manifest::from_baked_json(json) else {
            panic!("baked manifest with client metadata must load: {json}");
        };
        assert_eq!(baked.adapters["cloudflare"].client_info, Some(cloudflare));
        assert_eq!(baked.adapters["spin"].client_info, Some(spin));
        assert_eq!(baked.adapters["axum"].ja4, manifest.adapters["axum"].ja4);
        assert!(baked.client_info_direct_ingress("Cloudflare"));
        assert!(!baked.client_info_direct_ingress("spin"));
        assert!(!baked.client_info_direct_ingress("axum"));
        assert!(!baked.client_info_direct_ingress("fastly"));
        let empty = ManifestAdapterClientInfo::default();
        assert!(!empty.direct_ingress());
    }

    #[test]
    fn client_metadata_tables_reject_wrong_adapters_and_shapes() {
        for (manifest, expected) in [
            (
                "[adapters.axum.client_info]\ndirect_ingress = true\n",
                "only Cloudflare and Spin",
            ),
            (
                "[adapters.fastly.client_info]\ndirect_ingress = true\n",
                "only Cloudflare and Spin",
            ),
            (
                "[adapters.spin.ja4]\nsource = \"protected-cloudfront\"\n",
                "only Axum selects a JA4 source",
            ),
            (
                "[adapters.cloudflare.client_info]\ntrusted = true\n",
                "unknown field",
            ),
            (
                "[adapters.axum.ja4]\nsource = \"cloudfront\"\n",
                "unknown variant",
            ),
            ("[adapters.axum.ja4]\nheader = \"x-ja4\"\n", "unknown field"),
        ] {
            let err = ManifestLoader::try_load_from_str(manifest)
                .err()
                .unwrap_or_else(|| panic!("must reject: {manifest}"));
            assert!(err.to_string().contains(expected), "{manifest}: {err}");
        }
    }

    #[test]
    fn cloudflare_records_table_loads_and_survives_baking() {
        let loaded = ManifestLoader::try_load_from_str(
            "[stores.kv]\nids = [\"identity\", \"cache\"]\ndefault = \"cache\"\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\n",
        )
        .expect("cloudflare records table");
        let manifest = loaded.manifest();
        assert_eq!(
            manifest.cloudflare_records().map(|rec| rec.ids.as_slice()),
            Some(&["identity".to_owned()][..])
        );
        assert_eq!(
            manifest.cloudflare_record_binding(),
            DEFAULT_CLOUDFLARE_RECORD_BINDING
        );

        let custom = ManifestLoader::try_load_from_str(
            "[stores.kv]\nids = [\"identity\"]\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\nbinding = \"CUSTOM_RECORDS_DO\"\n",
        )
        .expect("custom binding");
        let json: &'static str = Box::leak(
            serde_json::to_string(custom.manifest())
                .expect("serialize")
                .into_boxed_str(),
        );
        let BakedManifest::Present(baked) = Manifest::from_baked_json(json) else {
            panic!("baked manifest with cloudflare records must load: {json}");
        };
        assert_eq!(baked.cloudflare_record_binding(), "CUSTOM_RECORDS_DO");
        assert_eq!(
            baked.cloudflare_records().map(|rec| rec.ids.as_slice()),
            Some(&["identity".to_owned()][..])
        );
    }

    #[test]
    fn cloudflare_records_table_rejects_invalid_configs() {
        for (manifest, expected) in [
            (
                "[stores.kv]\nids = [\"identity\"]\n\n[adapters.spin.records]\nids = [\"identity\"]\n",
                "only Cloudflare declares Durable Object record bindings",
            ),
            (
                "[stores.kv]\nids = [\"identity\"]\n\n[adapters.cloudflare.records]\nids = []\n",
                "must list at least one logical `[stores.kv]` id",
            ),
            (
                "[stores.kv]\nids = [\"identity\"]\n\n[adapters.cloudflare.records]\nids = [\"identity\", \"identity\"]\n",
                "more than once",
            ),
            (
                "[stores.kv]\nids = [\"cache\"]\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\n",
                "not declared in `[stores.kv].ids`",
            ),
            (
                "[stores.kv]\nids = [\"identity\"]\n\n[[environment.secrets]]\nname = \"api_key\"\nenv = \"EDGEZERO_RECORD_SHARDS\"\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\n",
                "or environment binding",
            ),
            (
                "[adapters.cloudflare.records]\nids = [\"identity\"]\n",
                "not declared in `[stores.kv].ids`",
            ),
            (
                "[stores.kv]\nids = [\"identity\"]\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\nbinding = \"9BAD\"\n",
                "ASCII Wrangler binding identifier",
            ),
            (
                "[stores.kv]\nids = [\"identity\", \"cache\"]\ndefault = \"cache\"\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\nbinding = \"cache\"\n",
                "collides with a declared store id",
            ),
            (
                "[stores.kv]\nids = [\"identity\"]\n\n[adapters.cloudflare.records]\nids = [\"identity\"]\nshards = 64\n",
                "unknown field",
            ),
        ] {
            let err = ManifestLoader::try_load_from_str(manifest)
                .err()
                .unwrap_or_else(|| panic!("must reject: {manifest}"));
            assert!(err.to_string().contains(expected), "{manifest}: {err}");
        }
    }

    #[test]
    fn axum_geo_table_rejects_invalid_shapes() {
        for (manifest, expected) in [
            (
                "[adapters.axum.geo]\nprovider = \"off\"\nalb_peer_cidrs = []\n",
                "must not set source policy fields",
            ),
            (
                "[adapters.axum.geo]\nprovider = \"kv\"\nalb_peer_cidrs = []\n",
                "KV and CloudFront geo fields cannot be combined",
            ),
            (
                "[adapters.axum.geo]\nprovider = \"maxmind\"\n",
                "unknown variant",
            ),
            (
                "[adapters.axum.geo]\nregion_header = \"x\"\n",
                "unknown field",
            ),
            (
                "[adapters.fastly.geo]\nprovider = \"cloudfront\"\n",
                "only Axum selects geo",
            ),
        ] {
            let err = ManifestLoader::try_load_from_str(manifest)
                .err()
                .unwrap_or_else(|| panic!("must reject: {manifest}"));
            assert!(err.to_string().contains(expected), "{manifest}: {err}");
        }
    }

    #[test]
    fn empty_manifest_has_no_config_store() {
        let mfest = ManifestLoader::load_from_str("");
        assert!(mfest.manifest().stores.config.is_none());
    }

    // Multiple triggers test
    #[test]
    fn triggers_with_all_fields() {
        let manifest = r#"
[[triggers.http]]
id = "route-1"
class = "auction"
path = "/api/users"
methods = ["GET", "POST"]
handler = "handlers::users"
adapters = ["axum", "fastly"]
description = "User management endpoint"
body-mode = "buffered"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let trigger = &loader.manifest().triggers.http[0];
        assert_eq!(trigger.id.as_deref(), Some("route-1"));
        assert_eq!(trigger.class.as_deref(), Some("auction"));
        assert_eq!(trigger.path, "/api/users");
        assert_eq!(trigger.methods(), vec!["GET", "POST"]);
        assert_eq!(trigger.handler.as_deref(), Some("handlers::users"));
        assert_eq!(trigger.adapters, vec!["axum", "fastly"]);
        assert_eq!(
            trigger.description.as_deref(),
            Some("User management endpoint")
        );
        assert_eq!(trigger.body_mode, Some(BodyMode::Buffered));
    }

    #[test]
    fn http_trigger_rejects_empty_route_class() {
        let manifest = r#"
[[triggers.http]]
class = ""
path = "/api/users"
"#;
        let error = ManifestLoader::try_load_from_str(manifest)
            .err()
            .expect("an empty route class must fail validation");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    // -- Secret store config -----------------------------------------------

    #[test]
    fn secret_store_enabled_is_false_when_absent() {
        let manifest = ManifestLoader::load_from_str("[app]\nname = \"x\"\n");
        assert!(!manifest.manifest().secret_store_enabled("fastly"));
        assert!(!manifest.manifest().secret_store_enabled("cloudflare"));
    }

    #[test]
    fn secret_store_enabled_is_true_when_declared() {
        let manifest = ManifestLoader::load_from_str("[stores.secrets]\nids = [\"default\"]\n");
        assert!(manifest.manifest().stores.secrets.is_some());
        assert!(manifest.manifest().secret_store_enabled("fastly"));
        assert!(manifest.manifest().secret_store_enabled("cloudflare"));
    }

    // -- Adapter host/port config ------------------------------------------

    #[test]
    fn adapter_definition_with_host_and_port() {
        let manifest = r#"
[adapters.axum.adapter]
crate = "crates/axum-adapter"
host = "0.0.0.0"
port = 3000
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let manifest_data = loader.manifest();
        let adapter = &manifest_data.adapters["axum"];
        assert_eq!(adapter.adapter.host.as_deref(), Some("0.0.0.0"));
        assert_eq!(adapter.adapter.port, Some(3000));
    }

    #[test]
    fn adapter_definition_host_and_port_default_to_none() {
        let manifest = r#"
[adapters.axum.adapter]
crate = "crates/axum-adapter"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let manifest_data = loader.manifest();
        let adapter = &manifest_data.adapters["axum"];
        assert!(adapter.adapter.host.is_none());
        assert!(adapter.adapter.port.is_none());
    }

    #[test]
    fn adapter_definition_accepts_spin_component_field() {
        // `component` is the Spin component id used by `provision`
        // and `config push` when `spin.toml` declares multiple
        // `[component.*]`. Documented in docs/guide/adapters/spin.md and
        // must round-trip through the manifest model now even though the
        // runtime ignores it.
        let manifest = r#"
[adapters.spin.adapter]
crate = "crates/my-app-adapter-spin"
manifest = "crates/my-app-adapter-spin/spin.toml"
component = "my-app"
"#;
        let loader = ManifestLoader::load_from_str(manifest);
        let manifest_data = loader.manifest();
        let adapter = &manifest_data.adapters["spin"];
        assert_eq!(adapter.adapter.component.as_deref(), Some("my-app"));
    }

    #[test]
    fn spin_kv_geo_manifest_accepts_deployment_selection() {
        let input = format!(
            r#"
[stores.kv]
ids = ["geo"]
[adapters.spin.geo]
provider = "kv"
store_id = "geo"
pin = "{}@{}"
reader_ip = "authenticated-header"
credential_variable = "geo_token"
"#,
            "a".repeat(64),
            "b".repeat(64)
        );
        let loaded = ManifestLoader::try_load_from_str(&input);
        assert!(loaded.is_ok(), "Spin KV deployment selection must load");
    }

    #[test]
    fn adapter_definition_rejects_unknown_field_with_migration_pointer() {
        // Hard cutoff: the portable manifest enumerates the per-adapter
        // tuning surface explicitly. Anything else (e.g. a stale
        // pre-rewrite `runtime` knob, or a typo'd `compnent`) is a load
        // error rather than a silent drop.
        let manifest = r#"
[adapters.axum.adapter]
crate = "crates/axum-adapter"
runtime_threads = 4
"#;
        let err = ManifestLoader::try_load_from_str(manifest)
            .err()
            .expect("unknown adapter-definition field must fail to load");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        let msg = err.to_string();
        assert!(
            msg.contains("runtime_threads"),
            "error should name the offending field, got: {msg}"
        );
        assert!(
            msg.contains("docs/guide/configuration.md#adapter-metadata"),
            "error should reference adapter metadata, got: {msg}"
        );
    }

    #[test]
    fn rejects_hyphenated_store_id() {
        let manifest = r#"
[app]
name = "demo"

[stores.config]
ids = ["feature-flags"]
default = "feature-flags"

[adapters.axum]
"#;
        let err = ManifestLoader::try_load_from_str(manifest)
            .err()
            .expect("hyphenated store id must fail validation");
        let rendered = format!("{err}");
        assert!(rendered.contains("feature-flags"), "{rendered}");
        assert!(
            rendered.contains("POSIX") || rendered.contains("env") || rendered.contains("hyphen"),
            "error should mention the env-export constraint; got: {rendered}"
        );
    }

    #[test]
    fn accepts_underscore_only_store_id() {
        let manifest = r#"
[app]
name = "demo"

[stores.config]
ids = ["feature_flags"]
default = "feature_flags"

[adapters.axum]
"#;
        ManifestLoader::try_load_from_str(manifest)
            .expect("underscore-only store id must be accepted");
    }

    #[test]
    fn rejects_double_underscore_in_store_id() {
        let manifest = r#"
[app]
name = "demo"

[stores.config]
ids = ["feature__flags"]
default = "feature__flags"

[adapters.axum]
"#;
        ManifestLoader::try_load_from_str(manifest)
            .err()
            .expect("double-underscore store id must fail validation");
    }

    #[test]
    fn deployed_populated_fields_reports_service_id_when_set() {
        let deployed = ManifestAdapterDeployed {
            service_id: Some("SVC1".to_owned()),
            ..ManifestAdapterDeployed::default()
        };
        assert_eq!(deployed.populated_fields(), vec!["service_id"]);
    }

    #[test]
    fn deployed_populated_fields_reports_kv_maps_when_non_empty() {
        let mut deployed = ManifestAdapterDeployed::default();
        deployed
            .kv_namespaces
            .insert("sessions".to_owned(), "abc".to_owned());
        assert_eq!(deployed.populated_fields(), vec!["kv_namespaces"]);
    }

    #[test]
    fn deployed_populated_fields_empty_when_all_defaults() {
        let deployed = ManifestAdapterDeployed::default();
        assert!(
            deployed.populated_fields().is_empty(),
            "{:?}",
            deployed.populated_fields()
        );
    }

    #[test]
    fn core_leaves_all_provider_ownership_to_registered_adapters() {
        for name in ["cloudflare", "spin", "custom"] {
            let body = format!("[adapters.{name}.deployed]\nservice_id = \"SVC1\"\n");
            ManifestLoader::try_load_from_str(&body)
                .expect("core validates structure, adapters own policy");
        }
    }

    #[test]
    fn core_accepts_deployed_field_under_owning_adapter() {
        // Fastly owns `service_id`; Cloudflare owns the KV maps.
        let toml = "[adapters.fastly.deployed]\nservice_id = \"SVC1\"\n\n[adapters.cloudflare.deployed.kv_namespaces]\nsessions = \"abc\"\n";
        ManifestLoader::try_load_from_str(toml)
            .expect("correctly-owned deployed fields must validate");
    }

    #[test]
    fn core_leaves_unknown_adapter_deployed_fields_to_the_cli() {
        // An out-of-tree adapter name core doesn't recognise defines
        // its own ownership; core must not reject it.
        let toml = "[adapters.myvendor.deployed]\nservice_id = \"SVC1\"\n";
        ManifestLoader::try_load_from_str(toml)
            .expect("unknown adapter's deployed fields are the CLI registry check's job");
    }

    #[test]
    fn deployed_populated_fields_reports_all_when_all_set() {
        let mut deployed = ManifestAdapterDeployed {
            service_id: Some("SVC1".to_owned()),
            ..ManifestAdapterDeployed::default()
        };
        deployed
            .kv_namespaces
            .insert("sessions".to_owned(), "abc".to_owned());
        deployed
            .preview_kv_namespaces
            .insert("sessions".to_owned(), "abc_preview".to_owned());
        assert_eq!(
            deployed.populated_fields(),
            vec!["kv_namespaces", "preview_kv_namespaces", "service_id"]
        );
    }

    #[test]
    fn baked_manifest_states_are_distinct() {
        assert!(matches!(
            Manifest::from_baked_json("not json"),
            BakedManifest::Malformed("baked manifest did not parse")
        ));
        assert!(matches!(
            Manifest::from_baked_json(r#"{"app":{"Capabilities":{}}}"#),
            BakedManifest::Malformed("baked manifest has misplaced capabilities")
        ));
        let baked = Manifest::from_baked_json(r#"{"capabilities":{"required":["outbound-http"]}}"#);
        let BakedManifest::Present(manifest) = baked else {
            panic!("expected present baked manifest");
        };
        assert_eq!(manifest.capabilities.required, [Capability::OutboundHttp]);
        assert!(matches!(
            BakedManifest::Absent.as_contract(),
            ManifestContract::None
        ));
        assert!(matches!(
            ManifestContract::from_opt(Some(manifest)),
            ManifestContract::Present(_)
        ));
    }
}
