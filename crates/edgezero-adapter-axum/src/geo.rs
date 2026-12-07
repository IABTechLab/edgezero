//! Explicit native Geo composition for an operator-protected CloudFront/ALB path.
//!
//! This policy declares external infrastructure protection. A matching socket peer
//! is not proof of an ALB credential rule or a particular `CloudFront` distribution.
//! See the native Geo guide for the required network, header and cache controls.
//!
//! Off is valid and is the default. Without an explicit selection the runner reads
//! `EDGEZERO__ADAPTER__GEO__*` settings, then the app's `[adapters.axum.geo]` manifest table.
//! An explicit selection overrides both:
//! ```
//! use edgezero_adapter_axum::dev_server::AxumRunOptions;
//! use edgezero_adapter_axum::geo::{NativeGeoCapability, NativeGeoSelection};
//! let options = AxumRunOptions::new("127.0.0.1:8787".parse()?)?
//!     .with_geo(NativeGeoSelection::Off);
//! assert_eq!(options.geo_capability()?, NativeGeoCapability::Off);
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! Capture capability from finalized options in the existing local initializer.
//! The selector compiles without `geo-cloudfront`, but startup then rejects it:
//! ```no_run
//! use edgezero_adapter_axum::dev_server::{AxumRunOptions, run_app_with_options_and_initializer};
//! use edgezero_adapter_axum::geo::{NativeGeoSelection, ProtectedCloudFrontAlb};
//! use edgezero_core::app::Hooks;
//!
//! fn run<A: Hooks>() -> anyhow::Result<()> {
//!     let policy = ProtectedCloudFrontAlb::new(
//!         ["10.42.1.0/24", "10.42.2.0/24"], "x-origin-verify-randomsuffix",
//!     )?;
//!     let options = AxumRunOptions::new("0.0.0.0:8787".parse()?)?
//!         .with_geo(NativeGeoSelection::CloudFront { policy });
//!     let capability = options.geo_capability()?;
//!     run_app_with_options_and_initializer::<A, _, _>(
//!         options, std::future::pending::<()>(), move |_app, _stores| {
//!             Box::pin(async move {
//!                 let _configured_capability = capability;
//!                 // Validate application requirements here, without inferring
//!                 // that every request will have geographic metadata.
//!                 Ok(())
//!             })
//!         },
//!     )
//! }
//! ```
//!
//! Supplied providers work without the built-in feature and use the same bounded,
//! synchronous, local-only contract. Construction belongs to the application:
//! ```
//! use std::sync::Arc;
//! use edgezero_adapter_axum::dev_server::AxumRunOptions;
//! use edgezero_adapter_axum::geo::{NativeGeoSelection, ProtectedCloudFrontAlb};
//! use edgezero_core::geo::{GeoInput, GeoProvider, GeoProviderId, GeoResolution};
//!
//! struct ExampleProvider;
//! impl GeoProvider for ExampleProvider {
//!     fn resolve(&self, _input: &GeoInput) -> GeoResolution {
//!         GeoResolution::MissingMetadata
//!     }
//! }
//! let policy = ProtectedCloudFrontAlb::new(
//!     ["10.42.1.0/24"], "x-origin-verify-randomsuffix",
//! )?;
//! let options = AxumRunOptions::new("127.0.0.1:8787".parse()?)?
//!     .with_geo(NativeGeoSelection::Supplied {
//!         policy,
//!         id: GeoProviderId::new("example.local")?,
//!         provider: Arc::new(ExampleProvider),
//!     });
//! let _capability = options.geo_capability()?;
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! Selections and startup errors are non-exhaustive: `geo-kv` adds a selection
//! variant, so a match needs a wildcard arm to compile with any feature set:
//! ```
//! #![deny(unreachable_patterns)]
//! use edgezero_adapter_axum::geo::{NativeGeoConfigError, NativeGeoSelection};
//! fn describe(selection: &NativeGeoSelection) -> &'static str {
//!     match selection {
//!         NativeGeoSelection::Off => "off",
//!         NativeGeoSelection::CloudFront { .. } => "cloudfront",
//!         NativeGeoSelection::Supplied { .. } => "supplied",
//!         _ => "another provider",
//!     }
//! }
//! # fn category(error: NativeGeoConfigError) -> u8 {
//! #     match error {
//! #         NativeGeoConfigError::InvalidProtectedPolicy
//! #         | NativeGeoConfigError::InvalidCredentialHeader
//! #         | NativeGeoConfigError::UnavailableCloudFront
//! #         | NativeGeoConfigError::ReservedProviderId
//! #         | NativeGeoConfigError::InvalidSelection
//! #         | NativeGeoConfigError::UnavailableKv
//! #         | NativeGeoConfigError::MissingKvBinding
//! #         | NativeGeoConfigError::KvPreparationDeadline
//! #         | NativeGeoConfigError::KvPreparationFailed => 0,
//! #         _ => 1,
//! #     }
//! # }
//! assert_eq!(describe(&NativeGeoSelection::Off), "off");
//! # assert_eq!(category(NativeGeoConfigError::InvalidSelection), 0);
//! ```
//!
//! Consumers distinguish every outcome. Even a located country/subdivision pair
//! is an estimate, and subdivision membership is not verified:
//! ```
//! use edgezero_core::geo::{GeoError, GeoOutcome, GeoStatus, GeoUnavailableReason};
//! fn describe(outcome: &GeoOutcome) -> &'static str {
//!     match outcome {
//!         GeoOutcome::NoSelection => "not configured",
//!         GeoOutcome::Selected { status, .. } => match status {
//!             GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress) => "source not admitted",
//!             GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata) => "metadata missing",
//!             GeoStatus::Unavailable(GeoUnavailableReason::MissingReaderIp) => "no checked reader",
//!             GeoStatus::Unavailable(GeoUnavailableReason::NoMatch) => "no geographic coverage",
//!             GeoStatus::Unavailable(GeoUnavailableReason::UnsupportedGeography) => "unknown country code",
//!             GeoStatus::Unavailable(_) => "geography unavailable",
//!             GeoStatus::Error(GeoError::InvalidAssertion) => "assertion rejected",
//!             GeoStatus::Error(GeoError::ProviderFailure) => "provider failed",
//!             GeoStatus::Located { location, .. } if location.subdivision().is_none() => "country only",
//!             GeoStatus::Located { .. } => "country and unverified subdivision assertion",
//!         },
//!     }
//! }
//! ```

#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "public composition types precede private request-bound resolution and tests"
)]
#![cfg_attr(
    any(feature = "geo-cloudfront", feature = "geo-kv"),
    expect(
        clippy::self_named_module_files,
        reason = "repo convention uses geo.rs with submodules under geo/, not mod.rs"
    )
)]

#[cfg(feature = "geo-cloudfront")]
mod cloudfront;

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use edgezero_core::env_config::EnvConfig;
use edgezero_core::geo::{
    GeoAssertion, GeoInput, GeoOutcome, GeoProvider, GeoProviderId, GeoResolution, GeoSource,
    GeoStatus, GeoTrustBasis, GeoUnavailableReason, GeoValueError,
};
use edgezero_core::http::{HeaderMap, HeaderName};
use edgezero_core::manifest::{BakedManifest, ManifestAdapterGeo, ManifestGeoProvider};
use edgezero_core::store_registry::KvRegistry;

use crate::diagnostics::NativeIngressMetadata;
use crate::native_stores::NativeSourcePlan;

use crate::peer_networks::PeerNetworks;
use crate::trusted_proxy::TrustedProxyPolicy;

/// Native KV Geo selection and checked reader-IP policy.
#[cfg(feature = "geo-kv")]
pub mod kv;
#[cfg(feature = "geo-kv")]
use kv::{KvGeoReaderIp, KvGeoSelection};

/// Bounded startup configuration categories. No policy inputs are retained.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum NativeGeoConfigError {
    #[error("native_geo: invalid protected source policy")]
    InvalidProtectedPolicy,
    #[error("native_geo: invalid credential removal policy")]
    InvalidCredentialHeader,
    #[error("native_geo: cloudfront implementation unavailable")]
    UnavailableCloudFront,
    #[error("native_geo: reserved supplied provider identity")]
    ReservedProviderId,
    #[error("native_geo: invalid provider selection")]
    InvalidSelection,
    #[error("native_geo: KV implementation unavailable")]
    UnavailableKv,
    #[error("native_geo: selected KV binding is undeclared or unavailable")]
    MissingKvBinding,
    #[error("native_geo: KV preparation deadline")]
    KvPreparationDeadline,
    #[error("native_geo: pinned KV data could not be prepared")]
    KvPreparationFailed,
}

/// An operator declaration of a credential-gated, isolated CloudFront/ALB path.
///
/// This is distinct from ordinary proxy trust. The policy contains no credential
/// value. The ALB must validate the credential before forwarding to the target.
#[derive(Clone)]
pub struct ProtectedCloudFrontAlb {
    networks: PeerNetworks,
    credential_header: HeaderName,
}

impl ProtectedCloudFrontAlb {
    /// Validate a nonempty bounded literal peer allowlist and dedicated header name.
    ///
    /// Names must be literal HTTP tokens of at most 128 ASCII bytes beginning with
    /// `x-`. The prefixes `x-forwarded-`, `x-amz-`, `x-amzn-`, and `x-edge-` are
    /// reserved, as are `x-real-ip`, `x-request-id`, and `x-correlation-id`.
    /// Neither malformed names nor network inputs are repaired or logged.
    ///
    /// # Errors
    /// Returns a fixed category for invalid networks or an unsafe header name.
    #[inline]
    pub fn new<I, S>(raw_networks: I, credential_name: &str) -> Result<Self, NativeGeoConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let networks = PeerNetworks::new(raw_networks)
            .map_err(|_error| NativeGeoConfigError::InvalidProtectedPolicy)?;
        if networks.is_empty() {
            return Err(NativeGeoConfigError::InvalidProtectedPolicy);
        }
        if credential_name.len() > 128 || !credential_name.is_ascii() {
            return Err(NativeGeoConfigError::InvalidCredentialHeader);
        }
        let normalized = credential_name.to_ascii_lowercase();
        if !normalized.starts_with("x-")
            || ["x-forwarded-", "x-amz-", "x-amzn-", "x-edge-"]
                .iter()
                .any(|prefix| normalized.starts_with(prefix))
            || ["x-real-ip", "x-request-id", "x-correlation-id"].contains(&normalized.as_str())
        {
            return Err(NativeGeoConfigError::InvalidCredentialHeader);
        }
        let credential_header = HeaderName::from_bytes(normalized.as_bytes())
            .map_err(|_error| NativeGeoConfigError::InvalidCredentialHeader)?;
        Ok(Self {
            networks,
            credential_header,
        })
    }

    /// Whether the owned socket peer is inside the protected ALB networks.
    pub(crate) fn admits(&self, peer: Option<SocketAddr>) -> bool {
        peer.is_some_and(|actual_peer| self.networks.trusts(actual_peer.ip()))
    }

    fn admit(&self, peer: Option<SocketAddr>, headers: &HeaderMap) -> Option<ProtectedAssertions> {
        self.admits(peer).then(|| {
            ProtectedAssertions(GeoInput {
                country: assertion(headers, VIEWER_COUNTRY),
                subdivision: assertion(headers, VIEWER_REGION),
            })
        })
    }
}

impl fmt::Debug for ProtectedCloudFrontAlb {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtectedCloudFrontAlb")
            .field("network_count", &self.networks.len())
            .finish_non_exhaustive()
    }
}

/// One complete deployment selection. Repeated `with_geo` calls replace it.
#[derive(Clone, Default)]
#[non_exhaustive]
pub enum NativeGeoSelection {
    #[default]
    Off,
    #[cfg(feature = "geo-kv")]
    Kv(KvGeoSelection),
    CloudFront {
        policy: ProtectedCloudFrontAlb,
    },
    /// A custom resolver for the two bounded assertion slots on the protected CloudFront/ALB
    /// path. Located results use `GeoSource::CloudFront`, just like the built-in provider.
    Supplied {
        policy: ProtectedCloudFrontAlb,
        id: GeoProviderId,
        provider: Arc<dyn GeoProvider + Send + Sync>,
    },
}

impl fmt::Debug for NativeGeoSelection {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Off => f.write_str("Off"),
            #[cfg(feature = "geo-kv")]
            Self::Kv(selection) => fmt::Debug::fmt(selection, f),
            Self::CloudFront { policy } => f
                .debug_struct("CloudFront")
                .field("policy", policy)
                .finish(),
            Self::Supplied { policy, id, .. } => f
                .debug_struct("Supplied")
                .field("policy", policy)
                .field("id", id)
                .finish_non_exhaustive(),
        }
    }
}

/// Owned startup capability, not proof of per-request coverage or infrastructure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NativeGeoCapability {
    Off,
    Selected {
        provider: GeoProviderId,
        source: GeoSource,
        trust_basis: GeoTrustBasis,
    },
}

/// Resolves the startup selection: an explicit [`AxumRunOptions::with_geo`] wins,
/// then `EDGEZERO__ADAPTER__GEO__*` settings, then the baked `[adapters.axum.geo]`
/// table. With none of them geo stays off.
///
/// [`AxumRunOptions::with_geo`]: crate::run_options::AxumRunOptions::with_geo
pub(crate) fn resolve(
    explicit: Option<&NativeGeoSelection>,
    env: &EnvConfig,
    manifest: &BakedManifest,
    proxy_policy: &TrustedProxyPolicy,
) -> Result<NativeGeoPlan, NativeGeoConfigError> {
    let configured = match explicit {
        Some(selection) => selection.clone(),
        None => configured_selection(env, manifest_geo(manifest))?,
    };
    #[cfg(feature = "geo-kv")]
    if let NativeGeoSelection::Kv(selection) = configured {
        selection.validate_proxy_policy(proxy_policy)?;
        return Ok(NativeGeoPlan::Kv(selection));
    }
    #[cfg(not(feature = "geo-kv"))]
    let _: &TrustedProxyPolicy = proxy_policy;
    NativeGeo::validate(&configured).map(NativeGeoPlan::Ready)
}

fn manifest_geo(baked: &BakedManifest) -> Option<&ManifestAdapterGeo> {
    // An absent or malformed manifest selects nothing; app building rejects malformed.
    let BakedManifest::Present(manifest) = baked else {
        return None;
    };
    let (_name, adapter) = manifest.adapter_entry("axum")?;
    adapter.geo.as_ref()
}

/// Whether the app bakes an `[adapters.axum.geo]` table; the development runner ignores it.
pub(crate) fn has_manifest_geo(manifest: &BakedManifest) -> bool {
    manifest_geo(manifest).is_some()
}

fn configured_selection(
    env: &EnvConfig,
    defaults: Option<&ManifestAdapterGeo>,
) -> Result<NativeGeoSelection, NativeGeoConfigError> {
    if env
        .get(&["adapter", "geo", "credential_variable"])
        .is_some()
    {
        return Err(NativeGeoConfigError::InvalidSelection);
    }
    let env_provider = env.get(&["adapter", "geo", "provider"]);
    let env_networks = env.get(&["adapter", "geo", "alb_peer_cidrs"]);
    let env_header = env.get(&["adapter", "geo", "origin_credential_header_name"]);
    let provider = match env_provider {
        Some("cloudfront") => Some(ManifestGeoProvider::CloudFront),
        Some("kv") => Some(ManifestGeoProvider::Kv),
        Some("off") => Some(ManifestGeoProvider::Off),
        Some(_) => return Err(NativeGeoConfigError::InvalidSelection),
        None => defaults.and_then(|geo| geo.provider),
    };
    let kv_keys = [
        "store_id",
        "pin",
        "reader_ip",
        "lookup_timeout_ms",
        "max_in_flight",
    ];
    let has_env_kv = kv_keys
        .into_iter()
        .any(|key| env.get(&["adapter", "geo", key]).is_some());
    if (provider != Some(ManifestGeoProvider::Kv) && has_env_kv)
        || (provider == Some(ManifestGeoProvider::Kv)
            && (env_networks.is_some() || env_header.is_some()))
    {
        return Err(NativeGeoConfigError::InvalidSelection);
    }
    // When settings switch providers, only their own fields may carry over.
    let manifest = defaults.filter(|geo| geo.provider.is_none() || geo.provider == provider);
    match provider {
        Some(ManifestGeoProvider::Kv) => configured_kv(env, manifest),
        Some(ManifestGeoProvider::CloudFront) => {
            if manifest.is_some_and(ManifestAdapterGeo::has_kv_fields) {
                return Err(NativeGeoConfigError::InvalidSelection);
            }
            let header = env_header
                .or_else(|| manifest?.origin_credential_header_name.as_deref())
                .ok_or(NativeGeoConfigError::InvalidCredentialHeader)?;
            // Raw entries: the policy validator owns trimming and the byte and entry bounds.
            let policy = match env_networks {
                Some(raw) => ProtectedCloudFrontAlb::new(raw.split(','), header),
                None => ProtectedCloudFrontAlb::new(
                    manifest
                        .and_then(|geo| geo.alb_peer_cidrs.as_deref())
                        .unwrap_or_default(),
                    header,
                ),
            }?;
            Ok(NativeGeoSelection::CloudFront { policy })
        }
        // Policy without a selected provider is a misconfiguration, not a silent
        // off. A manifest CloudFront default may still be overridden to off.
        _ if env_networks.is_some()
            || env_header.is_some()
            || (provider.is_none()
                && manifest.is_some_and(|geo| {
                    geo.alb_peer_cidrs.is_some()
                        || geo.origin_credential_header_name.is_some()
                        || geo.has_kv_fields()
                })) =>
        {
            Err(NativeGeoConfigError::InvalidSelection)
        }
        _ => Ok(NativeGeoSelection::Off),
    }
}

fn configured_kv(
    env: &EnvConfig,
    manifest: Option<&ManifestAdapterGeo>,
) -> Result<NativeGeoSelection, NativeGeoConfigError> {
    #[cfg(not(feature = "geo-kv"))]
    {
        let _: (&EnvConfig, Option<&ManifestAdapterGeo>) = (env, manifest);
        Err(NativeGeoConfigError::UnavailableKv)
    }
    #[cfg(feature = "geo-kv")]
    {
        use NativeGeoConfigError::InvalidSelection;
        if manifest.is_some_and(|geo| {
            geo.alb_peer_cidrs.is_some() || geo.origin_credential_header_name.is_some()
        }) {
            return Err(InvalidSelection);
        }
        let get = |key| env.get(&["adapter", "geo", key]);
        let reader_ip = match get("reader_ip").or_else(|| manifest?.reader_ip.as_deref()) {
            Some("direct-peer") => KvGeoReaderIp::DirectPeer,
            Some("forwarded-required") => KvGeoReaderIp::ForwardedRequired,
            _ => return Err(InvalidSelection),
        };
        let timeout = match get("lookup_timeout_ms") {
            Some(raw) => raw.parse().ok(),
            None => manifest.and_then(|geo| geo.lookup_timeout_ms),
        }
        .ok_or(InvalidSelection)?;
        let max_in_flight = match get("max_in_flight") {
            Some(raw) => raw.parse().ok(),
            None => manifest.and_then(|geo| geo.max_in_flight),
        }
        .ok_or(InvalidSelection)?;
        let selection = KvGeoSelection::new(
            get("store_id")
                .or_else(|| manifest?.store_id.as_deref())
                .ok_or(InvalidSelection)?,
            get("pin")
                .or_else(|| manifest?.pin.as_deref())
                .ok_or(InvalidSelection)?,
            reader_ip,
            timeout,
            max_in_flight,
        )?;
        Ok(NativeGeoSelection::Kv(selection))
    }
}

/// A syntactically valid selection that still needs its serving binding.
pub(crate) enum NativeGeoPlan {
    Ready(NativeGeo),
    #[cfg(feature = "geo-kv")]
    Kv(KvGeoSelection),
}

impl NativeGeoPlan {
    /// The protected `CloudFront` path, when this selection carries one.
    pub(crate) fn protected_path(&self) -> Option<ProtectedCloudFrontAlb> {
        match self {
            Self::Ready(NativeGeo::Selected { policy, .. }) => Some(policy.clone()),
            Self::Ready(_) => None,
            #[cfg(feature = "geo-kv")]
            Self::Kv(_) => None,
        }
    }

    pub(crate) fn capability(&self) -> NativeGeoCapability {
        match self {
            Self::Ready(geo) => geo.capability(),
            #[cfg(feature = "geo-kv")]
            Self::Kv(selection) => NativeGeoCapability::Selected {
                provider: GeoProviderId::kv(),
                source: GeoSource::Kv,
                trust_basis: selection.trust_basis(),
            },
        }
    }

    #[cfg_attr(
        not(feature = "geo-kv"),
        expect(
            clippy::unnecessary_wraps,
            clippy::unused_self,
            reason = "share the runner's preparation path while compiled-out Geo needs no KV limit"
        )
    )]
    pub(crate) fn max_object_bytes(
        &self,
        sources: Option<&NativeSourcePlan>,
    ) -> Result<usize, NativeGeoConfigError> {
        #[cfg(feature = "geo-kv")]
        if let Self::Kv(selection) = self {
            return match sources {
                Some(plan) => {
                    use crate::native_stores::{NativeKvSource, NativeStoreSource};
                    let provider_cap = match plan.kv.get(selection.store_id()) {
                        Some(NativeStoreSource::BuiltIn(NativeKvSource::DynamoDb(settings))) => {
                            settings.limits.max_value_bytes
                        }
                        Some(NativeStoreSource::BuiltIn(NativeKvSource::Celld { .. })) => {
                            usize::try_from(plan.policies.celld.max_value_bytes)
                                .map_err(|_error| NativeGeoConfigError::InvalidSelection)?
                        }
                        Some(NativeStoreSource::BuiltIn(
                            NativeKvSource::DynamoDbRecords(_)
                            | NativeKvSource::CelldRecords { .. },
                        )) => return Err(NativeGeoConfigError::InvalidSelection),
                        Some(
                            NativeStoreSource::Local
                            | NativeStoreSource::Ready(_)
                            | NativeStoreSource::Prepare(_),
                        ) => kv::MAX_OBJECT_BYTES,
                        None => return Err(NativeGeoConfigError::MissingKvBinding),
                    };
                    Ok(provider_cap.min(kv::MAX_OBJECT_BYTES))
                }
                // Dev mode uses the declared local KV. It still validates the selected pin.
                None => Ok(kv::MAX_OBJECT_BYTES),
            };
        }
        let _: Option<&NativeSourcePlan> = sources;
        Ok(0)
    }

    #[cfg_attr(
        not(feature = "geo-kv"),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            reason = "only the optional KV provider awaits preparation"
        )
    )]
    pub(crate) async fn prepare(
        self,
        stores: Option<&KvRegistry>,
        max_object_bytes: usize,
    ) -> Result<NativeGeo, NativeGeoConfigError> {
        match self {
            Self::Ready(geo) => {
                let _: (Option<&KvRegistry>, usize) = (stores, max_object_bytes);
                Ok(geo)
            }
            #[cfg(feature = "geo-kv")]
            Self::Kv(selection) => selection
                .prepare(stores, max_object_bytes)
                .await
                .map(|prepared| NativeGeo::Kv(Arc::new(prepared))),
        }
    }
}

/// Validated runner-owned composition, never installed in public extensions.
#[derive(Clone, Default)]
pub(crate) enum NativeGeo {
    #[default]
    Off,
    #[cfg(feature = "geo-kv")]
    Kv(Arc<kv::PreparedKvGeo>),
    Selected {
        policy: ProtectedCloudFrontAlb,
        id: GeoProviderId,
        provider: Arc<dyn GeoProvider + Send + Sync>,
    },
}

impl NativeGeo {
    pub(crate) fn validate(selection: &NativeGeoSelection) -> Result<Self, NativeGeoConfigError> {
        match selection {
            NativeGeoSelection::Off => Ok(Self::Off),
            #[cfg(feature = "geo-kv")]
            NativeGeoSelection::Kv(_) => Err(NativeGeoConfigError::InvalidSelection),
            #[cfg(feature = "geo-cloudfront")]
            NativeGeoSelection::CloudFront { policy } => Ok(Self::Selected {
                policy: policy.clone(),
                id: GeoProviderId::cloudfront(),
                provider: Arc::new(cloudfront::CloudFrontProvider),
            }),
            #[cfg(not(feature = "geo-cloudfront"))]
            NativeGeoSelection::CloudFront { .. } => {
                Err(NativeGeoConfigError::UnavailableCloudFront)
            }
            NativeGeoSelection::Supplied {
                policy,
                id,
                provider,
            } => {
                // Every built-in or platform identity, even one taken from a platform
                // outcome, fails the label check that owns the reserved list.
                if GeoProviderId::new(id.as_str()) == Err(GeoValueError::ReservedProviderId) {
                    return Err(NativeGeoConfigError::ReservedProviderId);
                }
                Ok(Self::Selected {
                    policy: policy.clone(),
                    id: id.clone(),
                    provider: Arc::clone(provider),
                })
            }
        }
    }

    pub(crate) fn capability(&self) -> NativeGeoCapability {
        match self {
            Self::Off => NativeGeoCapability::Off,
            #[cfg(feature = "geo-kv")]
            Self::Kv(prepared) => NativeGeoCapability::Selected {
                provider: GeoProviderId::kv(),
                source: GeoSource::Kv,
                trust_basis: prepared.trust_basis(),
            },
            Self::Selected { id, .. } => NativeGeoCapability::Selected {
                provider: id.clone(),
                source: GeoSource::CloudFront,
                trust_basis: GeoTrustBasis::DeclaredProtectedAlb,
            },
        }
    }

    pub(crate) fn strip_credential(&self, headers: &mut HeaderMap) {
        if let Self::Selected { policy, .. } = self {
            let _removed = headers.remove(&policy.credential_header);
        }
    }

    #[cfg_attr(
        not(feature = "geo-kv"),
        expect(
            clippy::unused_async,
            clippy::unused_async_trait_impl,
            reason = "only the optional KV provider awaits request I/O"
        )
    )]
    pub(crate) async fn resolve_request(
        &self,
        peer: Option<SocketAddr>,
        assertions: Option<ProtectedAssertions>,
        checked: Option<&NativeIngressMetadata>,
    ) -> GeoOutcome {
        #[cfg(feature = "geo-kv")]
        if let Self::Kv(provider) = self {
            return GeoOutcome::Selected {
                provider: GeoProviderId::kv(),
                status: provider.resolve(peer, checked).await,
            };
        }
        let _: (Option<SocketAddr>, Option<&NativeIngressMetadata>) = (peer, checked);
        self.resolve(assertions)
    }

    pub(crate) fn take_assertions(
        &self,
        peer: Option<SocketAddr>,
        headers: &mut HeaderMap,
    ) -> Option<ProtectedAssertions> {
        let admitted = match self {
            Self::Off => return None,
            Self::Selected { policy, .. } => policy.admit(peer, headers),
            // KV Geo reads the checked reader IP, but selected Geo never forwards raw fields.
            #[cfg(feature = "geo-kv")]
            Self::Kv(_) => None,
        };
        let _country = headers.remove(VIEWER_COUNTRY);
        let _region = headers.remove(VIEWER_REGION);
        admitted
    }

    pub(crate) fn resolve(&self, assertions: Option<ProtectedAssertions>) -> GeoOutcome {
        let Self::Selected { id, provider, .. } = self else {
            return GeoOutcome::NoSelection;
        };
        let status = match assertions {
            None => GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress),
            Some(ProtectedAssertions(input)) => match provider.resolve(&input) {
                GeoResolution::MissingMetadata => {
                    GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata)
                }
                GeoResolution::Error(error) => GeoStatus::Error(error),
                GeoResolution::Located(location) => GeoStatus::Located {
                    location,
                    source: GeoSource::CloudFront,
                    trust_basis: GeoTrustBasis::DeclaredProtectedAlb,
                },
            },
        };
        GeoOutcome::Selected {
            provider: id.clone(),
            status,
        }
    }
}

/// Bounded assertions captured from the validated received head and owned socket peer.
pub(crate) struct ProtectedAssertions(GeoInput);

const VIEWER_COUNTRY: &str = "cloudfront-viewer-country";
const VIEWER_REGION: &str = "cloudfront-viewer-country-region";

fn assertion<const N: usize>(headers: &HeaderMap, name: &'static str) -> GeoAssertion<N> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return GeoAssertion::absent();
    };
    if values.next().is_some() {
        return GeoAssertion::invalid();
    }
    GeoAssertion::from_bytes(first.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_options::AxumRunOptions;
    use edgezero_core::app::Hooks;
    use edgezero_core::error::EdgeError;
    use edgezero_core::geo::{CountryCode, GeoError, GeoLocation};
    use edgezero_core::http::HeaderValue;
    use edgezero_core::manifest::Manifest;
    use edgezero_core::router::RouterService;
    use std::iter::empty;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn policy() -> ProtectedCloudFrontAlb {
        ProtectedCloudFrontAlb::new(["127.0.0.1/32"], "x-origin-verify-fixture").unwrap()
    }

    fn resolved(
        explicit: Option<&NativeGeoSelection>,
        vars: &[(&str, &str)],
        manifest: &BakedManifest,
    ) -> Result<NativeGeoCapability, NativeGeoConfigError> {
        let env = EnvConfig::from_vars(vars.iter().copied());
        resolve(explicit, &env, manifest, &TrustedProxyPolicy::no_trust())
            .map(|geo| geo.capability())
    }

    fn baked(geo: &'static str) -> BakedManifest {
        let json: &'static str =
            Box::leak(format!(r#"{{"adapters":{{"axum":{{"geo":{geo}}}}}}}"#).into_boxed_str());
        let baked = Manifest::from_baked_json(json);
        assert!(matches!(baked, BakedManifest::Present(_)), "{json}");
        baked
    }

    #[test]
    fn geo_settings_resolve_explicit_then_env_then_manifest() {
        const CIDRS: &str = "EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS";
        const HEADER: &str = "EDGEZERO__ADAPTER__GEO__ORIGIN_CREDENTIAL_HEADER_NAME";
        const PROVIDER: &str = "EDGEZERO__ADAPTER__GEO__PROVIDER";
        let none = BakedManifest::Absent;
        let cloudfront = baked(
            r#"{"provider":"cloudfront","alb_peer_cidrs":["10.0.0.0/24"],"origin_credential_header_name":"x-origin-verify"}"#,
        );
        let header_only =
            baked(r#"{"provider":"cloudfront","origin_credential_header_name":"x-origin-verify"}"#);
        let off = Ok(NativeGeoCapability::Off);

        // Nothing selected stays off; an explicit selection beats settings and manifest.
        assert_eq!(resolved(None, &[], &none), off);
        assert_eq!(
            resolved(
                Some(&NativeGeoSelection::Off),
                &[(PROVIDER, "cloudfront")],
                &cloudfront
            ),
            off
        );
        // Settings override the manifest provider and fill deployment-only values.
        assert_eq!(resolved(None, &[(PROVIDER, "off")], &cloudfront), off);
        assert_eq!(
            resolved(None, &[], &header_only),
            Err(NativeGeoConfigError::InvalidProtectedPolicy),
            "manifest without networks needs the setting"
        );
        assert_eq!(
            resolved(
                None,
                &[(PROVIDER, "cloudfront"), (CIDRS, "10.0.0.0/24")],
                &none
            ),
            Err(NativeGeoConfigError::InvalidCredentialHeader)
        );
        assert_eq!(
            resolved(
                None,
                &[
                    (CIDRS, "10.0.0.0/24, 10.0.1.0/24"),
                    (HEADER, "x-forwarded-for")
                ],
                &header_only
            ),
            Err(NativeGeoConfigError::InvalidCredentialHeader),
            "setting header replaces the manifest header and is validated"
        );
        // Misconfiguration never falls back to off.
        for (vars, manifest) in [
            (vec![(PROVIDER, "maxmind")], &none),
            (vec![(CIDRS, "10.0.0.0/24")], &none),
            (
                vec![(PROVIDER, "off"), (HEADER, "x-origin-verify")],
                &cloudfront,
            ),
        ] {
            assert_eq!(
                resolved(None, &vars, manifest),
                Err(NativeGeoConfigError::InvalidSelection),
                "{vars:?}"
            );
        }
        assert_eq!(
            resolved(None, &[], &baked(r#"{"alb_peer_cidrs":["10.0.0.0/24"]}"#)),
            Err(NativeGeoConfigError::InvalidSelection)
        );
        assert_eq!(resolved(None, &[], &baked(r#"{"provider":"off"}"#)), off);

        let selected = [
            resolved(None, &[], &cloudfront),
            resolved(None, &[(CIDRS, "10.0.0.0/24, 10.0.1.0/24")], &header_only),
            resolved(
                None,
                &[
                    (PROVIDER, "cloudfront"),
                    (CIDRS, "10.0.0.0/24"),
                    (HEADER, "x-origin-verify"),
                ],
                &none,
            ),
        ];
        for result in selected {
            #[cfg(feature = "geo-cloudfront")]
            assert!(
                matches!(&result, Ok(NativeGeoCapability::Selected { provider, .. }) if provider == &GeoProviderId::cloudfront()),
                "{result:?}"
            );
            #[cfg(not(feature = "geo-cloudfront"))]
            assert_eq!(result, Err(NativeGeoConfigError::UnavailableCloudFront));
        }
    }

    #[test]
    fn axum_rejects_spin_credential_override() {
        struct NoGeo;
        #[expect(
            clippy::missing_trait_methods,
            reason = "fixture retains unused Hooks defaults"
        )]
        impl Hooks for NoGeo {
            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().build())
            }
        }
        let options = AxumRunOptions::from_vars([(
            "EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE",
            "geo_token",
        )])
        .unwrap();
        assert_eq!(
            options.geo_capability_for::<NoGeo>(),
            Err(NativeGeoConfigError::InvalidSelection)
        );
    }

    #[test]
    fn geo_manifest_table_detection_needs_a_baked_axum_geo_table() {
        assert!(has_manifest_geo(&baked(
            r#"{"provider":"cloudfront","alb_peer_cidrs":["10.0.0.0/24"],"origin_credential_header_name":"x-origin-verify"}"#
        )));
        assert!(has_manifest_geo(&baked(r#"{"provider":"off"}"#)));
        assert!(!has_manifest_geo(&BakedManifest::Absent));
        let without_geo = Manifest::from_baked_json(r#"{"adapters":{"axum":{}}}"#);
        assert!(matches!(without_geo, BakedManifest::Present(_)));
        assert!(!has_manifest_geo(&without_geo));
    }

    #[test]
    fn geo_settings_networks_keep_the_policy_input_bounds() {
        // The setting reaches the policy validator unmodified, so its control-character
        // and 16,384-byte input checks apply exactly as they do to direct construction.
        let oversized = format!("127.0.0.1/32{}", " ".repeat(0x4000));
        for networks in ["127.0.0.1/32\n", oversized.as_str()] {
            assert_eq!(
                ProtectedCloudFrontAlb::new([networks], "x-origin-verify").err(),
                Some(NativeGeoConfigError::InvalidProtectedPolicy)
            );
            assert_eq!(
                resolved(
                    None,
                    &[
                        ("EDGEZERO__ADAPTER__GEO__PROVIDER", "cloudfront"),
                        ("EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS", networks),
                        (
                            "EDGEZERO__ADAPTER__GEO__ORIGIN_CREDENTIAL_HEADER_NAME",
                            "x-origin-verify"
                        ),
                    ],
                    &BakedManifest::Absent
                ),
                Err(NativeGeoConfigError::InvalidProtectedPolicy),
                "{} input bytes",
                networks.len()
            );
        }
    }

    #[test]
    fn geo_capability_for_applies_the_app_manifest() {
        struct GeoApp;
        #[expect(
            clippy::missing_trait_methods,
            reason = "fixture retains unused Hooks defaults"
        )]
        impl Hooks for GeoApp {
            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().build())
            }
            fn manifest() -> BakedManifest {
                Manifest::from_baked_json(
                    r#"{"adapters":{"axum":{"geo":{"provider":"cloudfront","alb_peer_cidrs":["10.0.0.0/24"],"origin_credential_header_name":"x-origin-verify"}}}}"#,
                )
            }
        }
        let options = AxumRunOptions::new("127.0.0.1:8080".parse().unwrap()).unwrap();
        assert_eq!(options.geo_capability(), Ok(NativeGeoCapability::Off));
        #[cfg(feature = "geo-cloudfront")]
        assert!(matches!(
            options.geo_capability_for::<GeoApp>(),
            Ok(NativeGeoCapability::Selected { .. })
        ));
        #[cfg(not(feature = "geo-cloudfront"))]
        assert_eq!(
            options.geo_capability_for::<GeoApp>(),
            Err(NativeGeoConfigError::UnavailableCloudFront)
        );
        // Settings feed only the runner view; the explicit-only view never errors on them.
        let partial =
            AxumRunOptions::from_vars([("EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS", "10.0.1.0/24")])
                .unwrap();
        assert_eq!(partial.geo_capability(), Ok(NativeGeoCapability::Off));
        let disabled =
            AxumRunOptions::from_vars([("EDGEZERO__ADAPTER__GEO__PROVIDER", "off")]).unwrap();
        assert_eq!(
            disabled.geo_capability_for::<GeoApp>(),
            Ok(NativeGeoCapability::Off)
        );
    }

    #[cfg(feature = "geo-kv")]
    #[test]
    fn geo_kv_manifest_defaults_and_overrides_require_usable_forwarding() {
        let manifest = baked(concat!(
            r#"{"provider":"kv","store_id":"geo_index","reader_ip":"direct-peer","pin":"#,
            "\"0000000000000000000000000000000000000000000000000000000000000000@",
            "1111111111111111111111111111111111111111111111111111111111111111\"",
            r#", "lookup_timeout_ms":100,"max_in_flight":32}"#,
        ));
        let capability = |trust_basis| {
            Ok(NativeGeoCapability::Selected {
                provider: GeoProviderId::kv(),
                source: GeoSource::Kv,
                trust_basis,
            })
        };
        assert_eq!(
            resolved(None, &[], &manifest),
            capability(GeoTrustBasis::CheckedDirectPeer)
        );
        let forwarded = ("EDGEZERO__ADAPTER__GEO__READER_IP", "forwarded-required");
        let family = ("EDGEZERO__ADAPTER__FORWARDING_HEADER_FAMILY", "forwarded");
        let cidrs = ("EDGEZERO__ADAPTER__TRUSTED_PROXY_CIDRS", "127.0.0.1/32");
        let plan =
            |options: &AxumRunOptions| options.native_geo(&manifest).map(|geo| geo.capability());
        let no_peers = AxumRunOptions::from_vars([forwarded, family]).unwrap();
        assert_eq!(plan(&no_peers), Err(NativeGeoConfigError::InvalidSelection));
        assert_eq!(
            plan(&no_peers.with_geo(NativeGeoSelection::Off)),
            Ok(NativeGeoCapability::Off)
        );
        assert_eq!(
            plan(&AxumRunOptions::from_vars([forwarded, family, cidrs]).unwrap()),
            capability(GeoTrustBasis::CheckedForwardedClient)
        );
    }

    #[test]
    fn geo_protected_policy_reuses_network_bounds() {
        assert_eq!(
            ProtectedCloudFrontAlb::new(empty::<&str>(), "x-origin-verify-fixture").unwrap_err(),
            NativeGeoConfigError::InvalidProtectedPolicy
        );
        ProtectedCloudFrontAlb::new(["127.0.0.1"; 256], "x-origin-verify-fixture").unwrap();
        assert_eq!(
            ProtectedCloudFrontAlb::new(["127.0.0.1"; 257], "x-origin-verify-fixture").unwrap_err(),
            NativeGeoConfigError::InvalidProtectedPolicy
        );
        let exact = format!("127.0.0.1{}", " ".repeat(0x4000 - 9));
        ProtectedCloudFrontAlb::new([exact.as_str()], "x-origin-verify-fixture").unwrap();
        assert_eq!(
            ProtectedCloudFrontAlb::new([format!("{exact} ")], "x-origin-verify-fixture")
                .unwrap_err(),
            NativeGeoConfigError::InvalidProtectedPolicy
        );
        for ranges in [
            vec!["0.0.0.0/0"],
            vec!["::/0"],
            vec!["0.0.0.0/1", "128.0.0.0/1"],
            vec!["::/1", "8000::/1"],
            vec!["::ffff:0:0/96"],
            vec!["not-a-network"],
        ] {
            assert_eq!(
                ProtectedCloudFrontAlb::new(ranges, "x-origin-verify-fixture").unwrap_err(),
                NativeGeoConfigError::InvalidProtectedPolicy
            );
        }
        let selected = ProtectedCloudFrontAlb::new(
            ["192.0.2.0/24", "2001:db8::/32"],
            "x-origin-verify-fixture",
        )
        .unwrap();
        let headers = HeaderMap::new();
        for peer in ["192.0.2.1:80", "[2001:db8::1]:80", "[::ffff:192.0.2.1]:80"] {
            assert!(
                selected
                    .admit(Some(peer.parse().unwrap()), &headers)
                    .is_some()
            );
        }
        assert!(selected.admit(None, &headers).is_none());
        assert!(
            selected
                .admit(Some("192.0.3.1:80".parse().unwrap()), &headers)
                .is_none()
        );
        ProtectedCloudFrontAlb::new(["192.0.2.0/24"; 256], "x-origin-verify-fixture").unwrap();
    }

    #[test]
    fn credential_names_are_dedicated_bounded_and_redacted() {
        for name in [
            "authorization",
            "cookie",
            "host",
            "forwarded",
            "CloudFront-Viewer-Country",
            "CloudFront-Viewer-Country-Region",
            "X-FORWARDED-FOR",
            "x-forwarded-host",
            "X-Real-IP",
            "X-Amz-Token",
            "x-amzn-trace-id",
            "x-edge-request",
            "x-request-id",
            "X-Correlation-ID",
            "x-bad name",
            "x-bad\r\nname",
            " x-secret",
            "x-secret ",
            "x-\u{e9}",
            "",
        ] {
            assert!(
                ProtectedCloudFrontAlb::new(["127.0.0.1"], name).is_err(),
                "{name:?}"
            );
        }
        let exact = format!("x-{}", "a".repeat(126));
        ProtectedCloudFrontAlb::new(["127.0.0.1"], &exact).unwrap();
        assert_eq!(
            ProtectedCloudFrontAlb::new(["127.0.0.1"], &format!("{exact}a")).unwrap_err(),
            NativeGeoConfigError::InvalidCredentialHeader
        );
        let policy =
            ProtectedCloudFrontAlb::new(["192.0.2.0/24"], "X-Origin-Private-Sentinel").unwrap();
        let debug = format!("{policy:?}");
        assert!(!debug.contains("192.0.2"));
        assert!(!debug.to_ascii_lowercase().contains("sentinel"));
        let error =
            ProtectedCloudFrontAlb::new(["not-a-network-secret"], "x-private-secret").unwrap_err();
        assert!(!format!("{error:?} {error}").contains("secret"));
    }

    struct CountingProvider {
        calls: Arc<AtomicUsize>,
        result: GeoResolution,
    }
    impl GeoProvider for CountingProvider {
        fn resolve(&self, _input: &GeoInput) -> GeoResolution {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.clone()
        }
    }

    #[test]
    fn source_admission_precedes_header_inspection_and_provider_calls() {
        let calls = Arc::new(AtomicUsize::new(0));
        let selected = NativeGeo::validate(&NativeGeoSelection::Supplied {
            policy: policy(),
            id: GeoProviderId::new("counting").unwrap(),
            provider: Arc::new(CountingProvider {
                calls: Arc::clone(&calls),
                result: GeoResolution::Error(GeoError::ProviderFailure),
            }),
        })
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.append("cloudfront-viewer-country", HeaderValue::from_static("US"));
        headers.append("cloudfront-viewer-country", HeaderValue::from_static("CA"));
        headers.insert(VIEWER_REGION, HeaderValue::from_static("CA"));
        for peer in [None, Some("192.0.2.1:80".parse().unwrap())] {
            let mut untrusted = headers.clone();
            let assertions = selected.take_assertions(peer, &mut untrusted);
            assert!(assertions.is_none());
            assert!(
                untrusted.is_empty(),
                "strip both fields, including duplicates"
            );
            assert_eq!(
                selected.resolve(assertions),
                GeoOutcome::Selected {
                    provider: GeoProviderId::new("counting").unwrap(),
                    status: GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress)
                }
            );
        }
        let peer = Some("127.0.0.1:80".parse().unwrap());
        let off_assertions = NativeGeo::Off.take_assertions(peer, &mut headers);
        assert!(off_assertions.is_none());
        assert_eq!(
            NativeGeo::Off.resolve(off_assertions),
            GeoOutcome::NoSelection
        );
        assert_eq!(headers.get_all(VIEWER_COUNTRY).iter().count(), 2);
        assert_eq!(headers[VIEWER_REGION], "CA");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        for (before, mut values) in [(0, headers), (1, HeaderMap::new())] {
            let assertions = selected.take_assertions(peer, &mut values);
            assert_eq!(calls.load(Ordering::SeqCst), before);
            assert!(values.is_empty());
            assert_eq!(
                selected.resolve(assertions),
                GeoOutcome::Selected {
                    provider: GeoProviderId::new("counting").unwrap(),
                    status: GeoStatus::Error(GeoError::ProviderFailure)
                }
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn duplicate_and_oversize_assertions_are_invalid_before_copying() {
        let mut headers = HeaderMap::new();
        headers.append("cloudfront-viewer-country", HeaderValue::from_static("US"));
        headers.append("cloudfront-viewer-country", HeaderValue::from_static("US"));
        assert_eq!(
            assertion::<2>(&headers, "cloudfront-viewer-country").as_bytes(),
            Err(GeoError::InvalidAssertion)
        );
        headers.remove("cloudfront-viewer-country");
        headers.insert("cloudfront-viewer-country", HeaderValue::from_static("USA"));
        assert_eq!(
            assertion::<2>(&headers, "cloudfront-viewer-country").as_bytes(),
            Err(GeoError::InvalidAssertion)
        );
        headers.insert(
            "cloudfront-viewer-country-region",
            HeaderValue::from_static("ABCD"),
        );
        assert_eq!(
            assertion::<3>(&headers, "cloudfront-viewer-country-region").as_bytes(),
            Err(GeoError::InvalidAssertion)
        );
    }

    #[test]
    fn credential_removal_strips_all_instances_and_preserves_geography() {
        let selected = NativeGeo::validate(&NativeGeoSelection::Supplied {
            policy: policy(),
            id: GeoProviderId::new("custom").unwrap(),
            provider: Arc::new(CountingProvider {
                calls: Arc::default(),
                result: GeoResolution::MissingMetadata,
            }),
        })
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.append("x-origin-verify-fixture", HeaderValue::from_static("first"));
        headers.append(
            "x-origin-verify-fixture",
            HeaderValue::from_static("second"),
        );
        headers.insert("cloudfront-viewer-country", HeaderValue::from_static("US"));
        selected.strip_credential(&mut headers);
        assert_eq!(headers.get_all("x-origin-verify-fixture").iter().count(), 0);
        assert_eq!(headers["cloudfront-viewer-country"], "US");
    }

    #[test]
    fn supplied_identity_cannot_claim_builtin_and_options_keep_thread_bounds() {
        fn assert_bounds<T>()
        where
            T: Clone + Send + Sync,
        {
        }
        assert_bounds::<AxumRunOptions>();
        // Platform outcomes hand out the other reserved identities.
        let platform_id = |source| {
            match GeoOutcome::platform(source, None, None) {
                GeoOutcome::Selected { provider, .. } => Some(provider),
                GeoOutcome::NoSelection => None,
            }
            .unwrap()
        };
        for id in [
            GeoProviderId::cloudfront(),
            platform_id(GeoSource::Fastly),
            platform_id(GeoSource::Cloudflare),
        ] {
            let error = NativeGeo::validate(&NativeGeoSelection::Supplied {
                policy: policy(),
                id: id.clone(),
                provider: Arc::new(CountingProvider {
                    calls: Arc::default(),
                    result: GeoResolution::Located(GeoLocation::new(
                        CountryCode::new("US").unwrap(),
                        None,
                    )),
                }),
            })
            .err();
            assert_eq!(
                error,
                Some(NativeGeoConfigError::ReservedProviderId),
                "{id:?}"
            );
        }
        let options = AxumRunOptions::new("127.0.0.1:8080".parse().unwrap()).unwrap();
        assert_eq!(options.geo_capability().unwrap(), NativeGeoCapability::Off);
        let supplied = NativeGeoSelection::Supplied {
            policy: policy(),
            id: GeoProviderId::new("custom").unwrap(),
            provider: Arc::new(CountingProvider {
                calls: Arc::default(),
                result: GeoResolution::MissingMetadata,
            }),
        };
        let selected_options = options.with_geo(supplied);
        assert!(
            matches!(selected_options.geo_capability().unwrap(), NativeGeoCapability::Selected { provider, .. } if provider.as_str() == "custom")
        );
        assert_eq!(
            selected_options
                .with_geo(NativeGeoSelection::Off)
                .geo_capability()
                .unwrap(),
            NativeGeoCapability::Off
        );
    }

    #[cfg(not(feature = "geo-cloudfront"))]
    #[test]
    fn compiled_out_builtin_is_an_error_not_off() {
        let selected = NativeGeoSelection::CloudFront { policy: policy() };
        assert_eq!(
            NativeGeo::validate(&selected).err(),
            Some(NativeGeoConfigError::UnavailableCloudFront)
        );
    }
}
