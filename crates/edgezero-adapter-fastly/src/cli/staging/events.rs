//! Fail-closed event requirements at Fastly publication boundaries.
#![expect(
    clippy::arbitrary_source_item_ordering,
    reason = "group the push and version publication checks before their shared readers"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::path::Path;

use edgezero_adapter::EventConfigProjection;
use edgezero_adapter::registry::AdapterPushContext;
use edgezero_core::blob_envelope::BlobEnvelope;
use serde::Deserialize;
use serde_json::Value;

use crate::chunked_config::resolve_fastly_config_value_typed;

use super::{
    ExistingResourceLink, FastlyApiToken, LoggingProviderSnapshot, ResourceKind,
    ServiceVersionRecord, fastly_api_get, links_by_identity, parse_resource_links,
    parse_service_versions, percent_encode_query_value, require_token, snapshot_logging_providers,
    validate_service_id,
};

#[cfg(test)]
#[cfg(unix)]
mod tests;

const VERIFICATION_SCOPE: &str = "linked-service visibility is limited to the Fastly token's scope";

#[derive(PartialEq, Eq)]
pub(super) struct DeployedVersions<'service> {
    environment_versions: BTreeMap<&'service str, (u64, &'service str)>,
    service_id: &'service str,
}

impl DeployedVersions<'_> {
    pub(super) fn version(&self, environment: &str) -> Option<u64> {
        self.environment_versions
            .get(environment)
            .map(|&(version, _)| version)
    }

    fn includes_service(&self, service_id: &str) -> bool {
        self.service_id == service_id
            || self
                .environment_versions
                .values()
                .any(|&(_, environment_service)| environment_service == service_id)
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct EventConfigSnapshot {
    endpoints: Vec<String>,
    sha256: String,
    store_id: String,
}

pub(in super::super) fn validate_event_push(
    manifest_root: &Path,
    adapter_manifest_path: Option<&str>,
    store_id: &str,
    logical_store: &str,
    push_ctx: &AdapterPushContext<'_>,
) -> Result<String, String> {
    let manifest_path = manifest_root.join(adapter_manifest_path.unwrap_or("fastly.toml"));
    let selected = super::super::provision_cloud::effective_fastly_service_id(&manifest_path)?
        .ok_or_else(|| {
            unavailable(
                "active destinations require FASTLY_SERVICE_ID or service_id in the selected fastly.toml",
            )
        })?;
    let selected_service_id = selected.into_id();
    let service_id = selected_service_id.as_str();
    let environment = if push_ctx.staging {
        "staging"
    } else {
        "production"
    };
    let token = require_token().map_err(unavailable)?;
    let versions = service_versions(service_id, &token)?;
    let deployed = deployed_versions(service_id, &versions)?;
    let target = deployed.version(environment).ok_or_else(|| {
        unavailable(format!(
            "service {service_id} has no deployed {environment} version"
        ))
    })?;
    let mut checked = BTreeSet::new();
    for version in deployed
        .environment_versions
        .values()
        .map(|&(version, _)| version)
        .collect::<BTreeSet<_>>()
    {
        let links = event_version_links(service_id, version, &token)?;
        let linked = config_store_link(&links, logical_store)?;
        if linked != Some(store_id) {
            if version == target {
                return Err(unavailable(format!(
                    "{environment} service {service_id} version {target} does not link Config Store alias `{logical_store}` to selected store {store_id}"
                )));
            }
            continue;
        }
        // Fastly's runtime key is the logical alias in every environment.
        require_event_endpoints(
            service_id,
            version,
            push_ctx.event_endpoints,
            &event_logging(service_id, version, &token)?,
        )?;
        checked.insert(version);
    }
    require_no_known_sharing(&deployed, store_id, &token)?;
    Ok(format!(
        "verified Fastly event endpoints for service {service_id} {environment} version {target} and all its deployed versions consuming `{logical_store}` in Config Store {store_id}: {checked:?}; {VERIFICATION_SCOPE}"
    ))
}

impl EventConfigSnapshot {
    pub(super) fn read(
        links: &[ExistingResourceLink],
        projection: EventConfigProjection,
        token: &FastlyApiToken,
    ) -> Result<Self, String> {
        let alias = projection.store_alias;
        let store_id = config_store_link(links, alias)?.ok_or_else(|| {
            unavailable(format!(
                "the candidate has no Config Store link for alias `{alias}`"
            ))
        })?;
        let root = config_item(store_id, alias, token)?;
        let body = resolve_fastly_config_value_typed(alias, root, |key| {
            config_item(store_id, key, token).map(Some)
        })
        .map_err(|_error| unavailable(format!("cannot resolve linked config entry `{alias}`")))?;
        let envelope: BlobEnvelope = serde_json::from_str(&body).map_err(|_error| {
            unavailable(format!("cannot decode linked config envelope `{alias}`"))
        })?;
        envelope.verify().map_err(unavailable)?;
        let mut endpoints = (projection.project)(&envelope.data).map_err(unavailable)?;
        endpoints.sort_unstable();
        endpoints.dedup();
        Ok(Self {
            endpoints,
            sha256: envelope.sha256,
            store_id: store_id.to_owned(),
        })
    }

    pub(super) fn verify_logging(
        &self,
        service_id: &str,
        version: u64,
        logging: &[LoggingProviderSnapshot],
    ) -> Result<(), String> {
        if self.endpoints.is_empty() {
            return Ok(());
        }
        require_event_endpoints(service_id, version, &self.endpoints, logging)
    }

    pub(super) fn verify_sharing(
        &self,
        deployed: &DeployedVersions<'_>,
        token: &FastlyApiToken,
    ) -> Result<(), String> {
        if self.endpoints.is_empty() {
            return Ok(());
        }
        require_no_known_sharing(deployed, &self.store_id, token)
    }

    pub(super) fn report(&self, service_id: &str, version: u64) {
        if !self.endpoints.is_empty() {
            log::info!(
                "verified Fastly event endpoints for service {service_id} version {version} using Config Store {}; {VERIFICATION_SCOPE}",
                self.store_id
            );
        }
    }
}

pub(super) fn validate_rollback_version(
    deployed: &DeployedVersions<'_>,
    version: u64,
    projection: EventConfigProjection,
    token: &FastlyApiToken,
) -> Result<(), String> {
    let service_id = deployed.service_id;
    let links = event_version_links(service_id, version, token)?;
    // Without the alias link, the version cannot read linked event selections.
    if config_store_link(&links, projection.store_alias)?.is_none() {
        log::info!(
            "Fastly service {service_id} version {version} does not link Config Store alias `{}`; no event endpoints to verify",
            projection.store_alias
        );
        return Ok(());
    }
    let snapshot = EventConfigSnapshot::read(&links, projection, token)?;
    if !snapshot.endpoints.is_empty() {
        snapshot.verify_logging(
            service_id,
            version,
            &event_logging(service_id, version, token)?,
        )?;
        snapshot.verify_sharing(deployed, token)?;
        snapshot.report(service_id, version);
    }
    Ok(())
}

pub(super) fn service_versions(
    service_id: &str,
    token: &FastlyApiToken,
) -> Result<Vec<ServiceVersionRecord>, String> {
    fastly_api_get(&format!("/service/{service_id}/version"), token)
        .and_then(|raw| parse_service_versions(&raw))
        .map_err(|_error| {
            unavailable(format!(
                "cannot read deployed versions for service {service_id}"
            ))
        })
}

/// Enumerate actual consumers; the legacy `staging` flag is not deployed state.
pub(super) fn deployed_versions<'service>(
    service_id: &'service str,
    versions: &'service [ServiceVersionRecord],
) -> Result<DeployedVersions<'service>, String> {
    let ambiguous = || {
        unavailable(format!(
            "service {service_id} has ambiguous deployed versions"
        ))
    };
    let mut deployed = BTreeMap::new();
    let mut environments = BTreeMap::new();
    for version in versions {
        if version.active
            && deployed
                .insert("production", (version.number, service_id))
                .is_some()
        {
            return Err(ambiguous());
        }
        for environment in &version.environments {
            // Fastly can repeat the production pointer on historical versions.
            // All copies must agree with each other and the active version below.
            let target = (environment.active_version, environment.service_id.as_str());
            let previous = environments.insert(environment.name.as_str(), target);
            let inconsistent = if environment.name == "production" {
                previous.is_some_and(|prior| prior != target)
            } else {
                // A staging record can name a shadow service, but must still
                // uniquely identify the version on which it appears.
                previous.is_some() || environment.active_version != version.number
            };
            if inconsistent {
                return Err(ambiguous());
            }
        }
    }
    if let Some(production) = environments.remove("production")
        && deployed.get("production") != Some(&production)
    {
        return Err(ambiguous());
    }
    deployed.extend(environments);
    Ok(DeployedVersions {
        environment_versions: deployed,
        service_id,
    })
}

fn event_version_links(
    service_id: &str,
    version: u64,
    token: &FastlyApiToken,
) -> Result<Vec<ExistingResourceLink>, String> {
    // The rollback action supplies an API token but does not install the Fastly CLI.
    fastly_api_get(
        &format!("/service/{service_id}/version/{version}/resource"),
        token,
    )
    .and_then(|raw| parse_resource_links(&raw))
    .map(|(links, _snapshot)| links)
    .map_err(|_error| {
        unavailable(format!(
            "cannot read resource links for service {service_id} version {version}"
        ))
    })
}

fn config_store_link<'links>(
    links: &'links [ExistingResourceLink],
    alias: &str,
) -> Result<Option<&'links str>, String> {
    // Refuse a malformed inventory instead of accepting the first match.
    links_by_identity(links).map_err(|_error| unavailable("ambiguous version resource links"))?;
    Ok(links.iter().find_map(|link| {
        (link.kind == ResourceKind::Config && link.alias == alias)
            .then_some(link.resource_id.as_str())
    }))
}

fn event_logging(
    service_id: &str,
    version: u64,
    token: &FastlyApiToken,
) -> Result<Vec<LoggingProviderSnapshot>, String> {
    snapshot_logging_providers(&format!("/service/{service_id}/version/{version}"), token).map_err(
        |_error| {
            unavailable(format!(
                "cannot list logging endpoints for service {service_id} version {version}"
            ))
        },
    )
}

fn require_event_endpoints(
    service_id: &str,
    version: u64,
    required: &[String],
    logging: &[LoggingProviderSnapshot],
) -> Result<(), String> {
    let mut endpoints = BTreeSet::new();
    for provider in logging {
        // snapshot_logging_providers has already verified an array of objects.
        let Some(rows) = provider.endpoints.as_array() else {
            return Err(unavailable(format!(
                "invalid logging/{} inventory",
                provider.kind
            )));
        };
        for row in rows {
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    unavailable(format!(
                        "unnamed logging/{} endpoint in service {service_id} version {version}",
                        provider.kind
                    ))
                })?;
            endpoints.insert(name);
        }
    }
    let missing = required
        .iter()
        .map(String::as_str)
        .filter(|name| !endpoints.contains(name))
        .collect::<BTreeSet<_>>();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "missing Fastly event logging endpoint(s) {missing:?} on service {service_id} version {version}"
        ))
    }
}

fn config_item(store_id: &str, key: &str, token: &FastlyApiToken) -> Result<String, String> {
    #[derive(Deserialize)]
    struct ConfigItem {
        item_key: String,
        item_value: String,
        store_id: String,
    }

    let encoded_id = config_store_path_id(store_id)?;
    // Preserve even dot-only keys as single path segments.
    let encoded_key = match key {
        "." => "%2E".to_owned(),
        ".." => "%2E%2E".to_owned(),
        _ => percent_encode_query_value(key)?,
    };
    let invalid = || {
        unavailable(format!(
            "cannot read exact Config Store {store_id} entry `{key}`"
        ))
    };
    let raw = fastly_api_get(
        &format!("/resources/stores/config/{encoded_id}/item/{encoded_key}"),
        token,
    )
    .map_err(|_error| invalid())?;
    let item: ConfigItem = serde_json::from_str(&raw).map_err(|_error| invalid())?;
    if item.store_id != store_id || item.item_key != key {
        return Err(invalid());
    }
    Ok(item.item_value)
}

fn require_no_known_sharing(
    deployed: &DeployedVersions<'_>,
    store_id: &str,
    token: &FastlyApiToken,
) -> Result<(), String> {
    #[derive(Deserialize)]
    struct LinkedService {
        id: String,
    }

    let encoded_id = config_store_path_id(store_id)?;
    let invalid = || {
        unavailable(format!(
            "cannot list linked services for Config Store {store_id}"
        ))
    };
    let raw = fastly_api_get(
        &format!("/resources/stores/config/{encoded_id}/services"),
        token,
    )
    .map_err(|_error| invalid())?;
    let services: Vec<LinkedService> = serde_json::from_str(&raw).map_err(|_error| invalid())?;
    let mut other = BTreeSet::new();
    for service in &services {
        validate_service_id(&service.id).map_err(|_error| invalid())?;
        if !deployed.includes_service(&service.id) {
            other.insert(service.id.as_str());
        }
    }
    if !other.is_empty() {
        return Err(format!(
            "Fastly Config Store {store_id} for service {} is shared with additional visible services {other:?}; use separate Config Stores ({VERIFICATION_SCOPE})",
            deployed.service_id
        ));
    }
    Ok(())
}

fn config_store_path_id(store_id: &str) -> Result<&str, String> {
    if store_id.is_empty()
        || !store_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Err(unavailable(
            "invalid Fastly Config Store ID in version resources",
        ));
    }
    Ok(store_id)
}

fn unavailable(message: impl Display) -> String {
    format!("Fastly event endpoint verification unavailable: {message}")
}
