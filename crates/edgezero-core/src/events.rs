//! Application-owned event records, separate from diagnostic logging.

#![cfg_attr(
    any(test, feature = "test-utils"),
    expect(
        clippy::self_named_module_files,
        reason = "only test builds have event submodules; retain the workspace module-file convention"
    )
)]

#[cfg(any(test, feature = "test-utils"))]
pub mod testing;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Logical destinations embedded in an application's runtime configuration.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventBindings {
    /// Bindings keyed by logical destination name.
    #[serde(default)]
    pub destinations: BTreeMap<String, EventDestination>,
}

/// Adapter-specific bindings for one logical destination.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventDestination {
    /// Named logging endpoint on Fastly Compute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fastly: Option<FastlyEventBinding>,
}

/// Runtime configuration for a Fastly Compute destination.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FastlyEventBinding {
    /// Physical logging endpoint name. Case is preserved.
    pub endpoint: String,
}

/// Structurally valid Fastly endpoint name. This does not establish existence.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct FastlyEndpointName(String);

/// Structural failure in the declarations or the selections of one stream.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum EventBindingError {
    /// Two selections in a stream point to the same Fastly endpoint.
    #[error("multiple selected event destinations use Fastly endpoint {:?}", .endpoint.as_str())]
    DuplicateFastlyEndpoint { endpoint: FastlyEndpointName },
    /// A stream selected a logical destination more than once.
    #[error("duplicate event destination selection {destination:?}")]
    DuplicateSelection { destination: String },
    /// A logical destination's Fastly endpoint name is invalid.
    #[error("invalid Fastly event endpoint name for destination {destination:?}")]
    InvalidFastlyEndpoint { destination: String },
    /// A selected destination has no Fastly binding.
    #[error("no Fastly event binding for destination {destination:?}")]
    MissingFastlyBinding { destination: String },
    /// A stream selected an undeclared logical destination.
    #[error("unknown event destination {destination:?}")]
    UnknownDestination { destination: String },
}

impl EventBindings {
    /// Whether any destinations were declared, regardless of stream selections.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.destinations.is_empty()
    }

    /// Resolve the current stream's physical requirements, in selection order.
    /// Unselected endpoints are structurally validated, but not returned.
    ///
    /// # Errors
    /// Rejects invalid declarations, unknown or repeated selections, absent Fastly
    /// bindings, and multiple selections that point to one endpoint.
    #[inline]
    pub fn resolve_fastly(
        &self,
        selected: &[String],
    ) -> Result<Vec<FastlyEndpointName>, EventBindingError> {
        self.validate_selection(selected)?;
        let mut endpoints = BTreeSet::new();
        let mut resolved = Vec::with_capacity(selected.len());
        for name in selected {
            let binding = self
                .destinations
                .get(name)
                .and_then(|destination| destination.fastly.as_ref())
                .ok_or_else(|| EventBindingError::MissingFastlyBinding {
                    destination: name.clone(),
                })?;
            if !endpoints.insert(binding.endpoint.as_str()) {
                return Err(EventBindingError::DuplicateFastlyEndpoint {
                    endpoint: FastlyEndpointName(binding.endpoint.clone()),
                });
            }
            resolved.push(FastlyEndpointName(binding.endpoint.clone()));
        }
        Ok(resolved)
    }

    /// Check every declared binding, including ones that are not selected.
    ///
    /// # Errors
    /// Returns the first structurally invalid Fastly endpoint declaration.
    #[inline]
    pub fn validate(&self) -> Result<(), EventBindingError> {
        for (destination, binding) in &self.destinations {
            if let Some(fastly) = &binding.fastly
                && !valid_fastly_endpoint(&fastly.endpoint)
            {
                return Err(EventBindingError::InvalidFastlyEndpoint {
                    destination: destination.clone(),
                });
            }
        }
        Ok(())
    }

    /// Validate declared bindings and a stream's logical selections, without
    /// requiring a particular adapter binding. An absent stream uses `&[]`.
    ///
    /// # Errors
    /// Rejects invalid declarations, undeclared selections and repeated logical names.
    #[inline]
    pub fn validate_selection(&self, selected: &[String]) -> Result<(), EventBindingError> {
        self.validate()?;
        let mut seen = BTreeSet::new();
        for name in selected {
            if !self.destinations.contains_key(name) {
                return Err(EventBindingError::UnknownDestination {
                    destination: name.clone(),
                });
            }
            if !seen.insert(name) {
                return Err(EventBindingError::DuplicateSelection {
                    destination: name.clone(),
                });
            }
        }
        Ok(())
    }
}

impl FastlyEndpointName {
    /// Physical endpoint name exactly as supplied in the application config.
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Facts about what a bound writer accepts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct EventCapabilities {
    /// Inclusive maximum UTF-8 record size in bytes. `None` means unknown, not unlimited.
    pub max_record_bytes: Option<usize>,
}

impl EventCapabilities {
    /// Describe a known inclusive record byte limit, or `None` when unknown.
    #[inline]
    #[must_use]
    pub const fn new(max_record_bytes: Option<usize>) -> Self {
        Self { max_record_bytes }
    }
}

/// Payload-free classification of a failure to obtain or use an event writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum EventError {
    /// The host rejected the endpoint handle during submission.
    #[error("event destination unavailable during submission")]
    EndpointUnavailable,
    /// There is no logical destination or adapter binding for the requested name.
    #[error("no event destination binding")]
    MissingBinding,
    /// The record exceeds a known byte limit (`Some`), or the host rejected its size (`None`).
    #[error("event record exceeds the transport size limit")]
    RecordTooLarge { limit: Option<usize> },
    /// The transport failed to open the configured destination.
    #[error("event destination resolution failed")]
    ResolutionFailed,
    /// The writer is being resolved or used outside its serving lifetime.
    #[error("event writer is outside its serving scope")]
    ScopeClosed,
    /// The transport reported a partial write, which may already have had a side effect.
    #[error("short event write: wrote {written} of {expected} bytes")]
    ShortWrite { expected: usize, written: usize },
    /// Submission encountered another transport failure.
    #[error("event record submission failed")]
    SubmissionFailed,
    /// The transport would alter the supplied record or cannot represent it.
    #[error("event record cannot be represented exactly")]
    UnrepresentableRecord,
    /// The adapter does not provide event writing.
    #[error("event writing is unsupported on this target")]
    UnsupportedTarget,
}

/// Reusable writer bound to one destination in the adapter's valid execution scope.
#[async_trait(?Send)]
pub trait EventWriter {
    /// Facts known about this destination's writer.
    fn capabilities(&self) -> EventCapabilities;

    /// Submit one opaque UTF-8 record. Success does not imply durable delivery
    /// or downstream acceptance.
    ///
    /// # Errors
    /// Reports representation, size, lifetime and transport failures. A failure
    /// can follow a partial side effect; the writer does not retry.
    async fn write(&self, record: &str) -> Result<(), EventError>;
}

type Resolver = dyn Fn(&str) -> Result<Box<dyn EventWriter>, EventError> + Send + Sync;

/// Resolves application destinations into local writers. The default registry
/// explicitly reports unsupported event writing and never redirects to logging.
#[derive(Clone, Default)]
pub struct EventRegistry(Option<Arc<Resolver>>);

impl EventRegistry {
    /// Whether this registry supports writing, without attempting resolution.
    #[inline]
    #[must_use]
    pub fn is_supported(&self) -> bool {
        self.0.is_some()
    }

    /// Construct a supported registry. The resolver can be shared in HTTP
    /// extensions, but the writers it returns need not be `Send`.
    #[inline]
    #[must_use]
    pub fn new<F>(resolve: F) -> Self
    where
        F: Fn(&str) -> Result<Box<dyn EventWriter>, EventError> + Send + Sync + 'static,
    {
        Self(Some(Arc::new(resolve)))
    }

    /// Resolve one logical name to a writer; does not verify that a downstream
    /// consumer exists or accepts records.
    ///
    /// # Errors
    /// Returns unsupported, missing binding, or resolution failure from the adapter.
    #[inline]
    pub fn writer(&self, name: &str) -> Result<Box<dyn EventWriter>, EventError> {
        self.0.as_ref().ok_or(EventError::UnsupportedTarget)?(name)
    }
}

fn valid_fastly_endpoint(name: &str) -> bool {
    !name.is_empty() && !name.contains(['\n', ':']) && !matches!(name, "stdout" | "stderr")
}

#[cfg(test)]
mod tests;
