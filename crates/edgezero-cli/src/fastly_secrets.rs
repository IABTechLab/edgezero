//! Host helpers shared with application-specific secret commands.

pub use edgezero_adapter::registry::{AdapterDeployContext, DeployStoreIds};
pub use edgezero_adapter_fastly::cli::secrets::{
    FASTLY_SECRET_MAX_BYTES, FastlySecretResources, FastlySecretResponse, FastlySecretTransport,
    FastlyStoreResource, SecretWriteAction, resolve_resources, resolve_resources_with_transport,
    secret_exists, secret_exists_with_transport, write_secret, write_secret_with_transport,
};

use crate::manifest_source;
use edgezero_core::manifest::ManifestLoader;
use std::path::Path;

/// Build the same target, manifest-selected paths, logical stores and variable
/// defaults used by a production deploy of this manifest. The caller supplies its
/// effective application manifest path, including any existing
/// `EDGEZERO_MANIFEST` selection; a relative path resolves against the current
/// directory, as deploy resolves `EDGEZERO_MANIFEST`.
///
/// # Errors
/// Returns an error for invalid manifests, missing Fastly configuration or
/// adapter manifest paths rejected by the lifecycle resolver.
#[inline]
pub fn context_from_manifest(
    path: &Path,
    service_id: Option<&str>,
) -> Result<AdapterDeployContext, String> {
    let canonical = manifest_source::canonical_regular_file(path, "explicit application manifest")?;
    let loader = ManifestLoader::from_path(&canonical).map_err(|error| {
        // Parser errors can contain source lines, including inline values.
        format!(
            "failed to load application manifest {} for Fastly secret operations ({:?})",
            path.display(),
            error.kind()
        )
    })?;
    let runtime = manifest_source::resolve_deploy_runtime_from_loaded("fastly", canonical, loader)?;
    let (context, path_error) = crate::deploy_context_from_runtime(&runtime);
    if let Some(error) = path_error {
        return Err(error);
    }
    Ok(AdapterDeployContext {
        service_id: service_id.map(str::to_owned),
        ..context
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::Action;
    use std::fs;

    fn deploy_context(manifest: &Path) -> Result<(AdapterDeployContext, Option<String>), String> {
        let invocation = manifest.parent().expect("manifest directory");
        let runtime = manifest_source::resolve_runtime_from(
            "fastly",
            Action::Deploy,
            invocation,
            Some(manifest.as_os_str().to_owned()),
        )?;
        Ok(crate::deploy_context_from_runtime(&runtime))
    }

    #[test]
    fn manifest_errors_name_the_path_without_exposing_parser_source() {
        let dir = tempfile::tempdir().expect("directory");
        let manifest = dir.path().join("selected-edgezero.toml");
        let missing = context_from_manifest(&manifest, None).expect_err("missing manifest");
        assert!(missing.contains(&manifest.display().to_string()));
        fs::write(
            &manifest,
            "[app]\nname = \"fixture\"\nprivate = \"private-canary-source\" trailing\n",
        )
        .expect("invalid manifest");
        let error = context_from_manifest(&manifest, None).expect_err("malformed manifest");
        assert!(error.contains(&manifest.display().to_string()));
        assert!(error.contains("InvalidData"));
        assert!(!error.contains("private-canary") && !error.contains("trailing"));
    }

    #[test]
    fn registered_target_platform_manifest_errors_match_deploy_resolution() {
        let dir = tempfile::tempdir().expect("directory");
        let manifest = dir.path().join("edgezero.toml");
        fs::write(&manifest, "[app]\nname = \"fixture\"\n[adapters.fastly.adapter]\ncrate = \"fixture\"\nmanifest = \"missing-fastly.toml\"\n")
            .expect("manifest");
        let expected = deploy_context(&manifest)
            .map(|_context| ())
            .expect_err("deploy resolver rejects missing platform manifest");
        assert!(expected.contains("missing-fastly.toml"), "{expected}");
        let error = context_from_manifest(&manifest, None)
            .expect_err("secret helpers reject the same platform manifest");
        assert_eq!(error, expected);
    }

    #[test]
    fn shell_target_defers_adapter_path_errors_for_deploy_but_secret_helpers_reject() {
        let dir = tempfile::tempdir().expect("directory");
        let manifest = dir.path().join("edgezero.toml");
        fs::write(&manifest, "[app]\nname = \"fixture\"\n[adapters.fastly.adapter]\ncrate = \"fixture\"\nmanifest = \"missing-fastly.toml\"\n[adapters.fastly.commands]\ndeploy = \"fictional-deploy\"\n")
            .expect("manifest");
        let (context, path_error) = deploy_context(&manifest).expect("shell deploy context");
        assert!(context.adapter_manifest_path.is_none());
        let expected = path_error.expect("deferred deploy error");
        assert!(expected.contains("missing-fastly.toml"), "{expected}");
        let error = context_from_manifest(&manifest, None)
            .expect_err("secret helpers require adapter path");
        assert_eq!(error, expected);
    }

    #[test]
    fn context_uses_selected_manifest_paths_stores_and_adapter_defaults() {
        let dir = tempfile::tempdir().expect("directory");
        let adapter = dir.path().join("selected-fastly.toml");
        fs::write(&adapter, "name = \"fictional\"").expect("adapter manifest");
        let manifest = dir.path().join("selected-edgezero.toml");
        fs::write(
            &manifest,
            r#"
[app]
name = "fictional"
[adapters.fastly.adapter]
crate = "fictional-fastly"
manifest = "selected-fastly.toml"
[stores.config]
ids = ["fictional_config"]
[stores.kv]
ids = ["fictional_kv"]
[stores.secrets]
ids = ["fictional_secrets"]
[[environment.variables]]
name = "SECRETS"
env = "EDGEZERO__STORES__SECRETS__FICTIONAL_SECRETS__NAME"
value = "physical-secrets"
adapters = ["fastly"]
"#,
        )
        .expect("application manifest");
        let context = context_from_manifest(&manifest, Some("FictionalService")).expect("context");
        assert_eq!(
            context.adapter_manifest_path,
            Some(adapter.canonicalize().expect("path"))
        );
        assert_eq!(
            context.application_manifest_path,
            Some(manifest.canonicalize().expect("path"))
        );
        let (mut deploy_context, path_error) = deploy_context(&manifest).expect("deploy context");
        assert!(path_error.is_none());
        deploy_context.service_id = Some("FictionalService".to_owned());
        assert_eq!(
            context, deploy_context,
            "secret helpers use deployment-selected context"
        );
        let target = context.execution_target.as_ref().expect("pinned target");
        assert_eq!(target.app_root(), dir.path().canonicalize().expect("root"));
        assert_eq!(
            target.platform_manifest(),
            Some(adapter.canonicalize().expect("path").as_path())
        );
        assert_eq!(context.service_id.as_deref(), Some("FictionalService"));
        assert_eq!(context.stores.secrets, ["fictional_secrets"]);
        assert_eq!(context.stores.config, ["fictional_config"]);
        assert_eq!(context.stores.kv, ["fictional_kv"]);
        assert_eq!(
            context
                .variable_defaults
                .get("EDGEZERO__STORES__SECRETS__FICTIONAL_SECRETS__NAME")
                .map(String::as_str),
            Some("physical-secrets")
        );
    }
}
