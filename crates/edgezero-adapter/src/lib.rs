#![expect(
    clippy::pub_use,
    reason = "crate-root re-exports for external callers; adapters + CLI read \
             `edgezero_adapter::TypeName` instead of `edgezero_adapter::registry::TypeName`"
)]

#[cfg(feature = "cli")]
pub mod atomic_file;
#[cfg(feature = "cli")]
pub mod env_file;
#[cfg(feature = "cli")]
pub mod env_records;

#[cfg(feature = "cli")]
pub mod local;

pub mod process;

pub mod registry;

#[cfg(feature = "cli")]
pub mod release;

pub mod scaffold;

pub mod tool_versions;

#[cfg(feature = "cli")]
pub mod cli_support;

// Re-exports so adapters + the CLI can write
// `edgezero_adapter::TypeName` instead of
// `edgezero_adapter::registry::TypeName`. Mirrors the surface
// adapters already touch via `registry::*` imports today.
#[cfg(feature = "cli")]
pub use registry::EventConfigProjection;
pub use registry::{
    Adapter, AdapterDeployedState, ProvisionMode, ProvisionOutcome, ProvisionStores,
    ResolvedStoreId, TypedSecretEntry, get_adapter,
};
