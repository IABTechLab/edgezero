use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use base16ct::lower::encode_string;
use edgezero_adapter::registry::{
    ActionOutcome, Adapter as _, AdapterAction, AdapterDeployContext, AdapterExecContext,
    AdapterPushContext, DeployOutcome, DeployStoreIds, ResolvedStoreId,
};
use edgezero_core::test_env::{EnvOverride, PathPrepend};
use serde_json::json;
use sha2::{Digest as _, Sha256};

use crate::chunked_config::prepare_fastly_config_entries;

use super::super::super::{FastlyCliAdapter, path_mutation_guard};
use super::{BlobEnvelope, EventConfigProjection, Value};

const ENDPOINT: &str = "AuctionResults";
const SERVICE: &str = "Service1";
const STORE: &str = "ConfigPhysical1";
const STORE_PATH: &str = "resources/stores/config/ConfigPhysical1";
const ALIAS: &str = "app_config";
const VERSIONS: &str = "service/Service1/version";
const PROJECTION: EventConfigProjection = EventConfigProjection {
    store_alias: ALIAS,
    project: project_endpoints,
};

const FASTLY: &str = r#"#!/bin/sh
root=$EDGEZERO_EVENT_FIXTURE
printf 'fastly %s\n' "$*" >> "$root/log"
case "$*" in
  'config-store list --json') /bin/cat "$root/stores" ;;
  'config-store-entry list --store-id=ConfigPhysical1 --json') printf '[]' ;;
  'config-store-entry update --store-id=ConfigPhysical1 --key=app_config --upsert --stdin') /bin/cat >/dev/null ;;
  'service resource-link list --service-id=Service1 --version='*' --json')
    version=${5#--version=}; /bin/cat "$root/service/Service1/version/$version/resource.json" ;;
  'service resource-link delete --service-id=Service1 --version=2 --id=AliasLink') ;;
  'service resource-link create --service-id=Service1 --version=2 --resource-id=ConfigPhysical1 --name=app_config')
    /bin/cp "$root/reconciled-links" "$root/service/Service1/version/2/resource.json" ;;
  'compute hash-files --package='*) printf '%0128d\n' 0 ;;
  'compute update --service-id=Service1 --version=2 --package='*) ;;
  'service version stage --service-id=Service1 --version=2') ;;
  *) exit 80 ;;
esac
"#;

const CURL: &str = r#"#!/bin/sh
root=$EDGEZERO_EVENT_FIXTURE
method=GET
while IFS= read -r line; do
    case "$line" in
      'header = "Fastly-Key: synthetic-token"') token=1 ;;
      'request = "PUT"') method=PUT ;;
      'url = "https://api.fastly.com/'*) path=${line#'url = "https://api.fastly.com/'}; path=${path%\"} ;;
    esac
done
[ "$token" = 1 ] || exit 81
printf '%s %s\n' "$method" "$path" >> "$root/log"
case "$method $path" in
  'PUT service/Service1/version/2/activate'|'PUT service/Service1/version/5/deactivate/staging') printf 200; exit 0 ;;
  GET*) ;;
  *) exit 82 ;;
esac
if [ -f "$root/$path.status" ]; then
    printf 'fixture response suppressed\n'; /bin/cat "$root/$path.status"
elif [ -f "$root/$path.json" ]; then
    /bin/cat "$root/$path.json"; printf '\n200'
    if [ -f "$root/$path.next" ]; then /bin/mv "$root/$path.next" "$root/$path.json"; fi
else
    case "$path" in
      */logging/*|*/domain|*/backend|*/healthcheck) printf '[]\n200' ;;
      */settings) printf '{}\n200' ;;
      'resources/stores/kv?limit=100'|'resources/stores/secret?limit=100') printf '{"data":[],"meta":{}}\n200' ;;
      *) printf 'unexpected GET\n404' ;;
    esac
fi
"#;

struct Provider {
    root: tempfile::TempDir,
    _path: PathPrepend,
    _fixture_path: EnvOverride,
    _service: EnvOverride,
    _token: EnvOverride,
}

impl Provider {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        for (name, script) in [("fastly", FASTLY), ("curl", CURL)] {
            let path = bin.join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let provider = Self {
            _path: PathPrepend::new(&bin),
            _fixture_path: EnvOverride::set("EDGEZERO_EVENT_FIXTURE", root.path()),
            _service: EnvOverride::set("FASTLY_SERVICE_ID", SERVICE),
            _token: EnvOverride::set("FASTLY_API_TOKEN", "synthetic-token"),
            root,
        };
        provider.write(
            "stores",
            &json!([{ "name": "SelectedStore", "id": STORE }]).to_string(),
        );
        provider.json(
            VERSIONS,
            &json!([
                {"number": 2_u64, "active": false, "locked": true, "environments": [
                    {"name": "production", "active_version": 4_u64, "service_id": SERVICE}
                ]},
                {"number": 4_u64, "active": true, "locked": true, "environments": [
                    {"name": "production", "active_version": 4_u64, "service_id": SERVICE}
                ]},
                {"number": 5_u64, "active": false, "locked": true, "staging": false, "environments": [
                    {"name": "staging", "active_version": 5_u64, "service_id": "Shadow1"}
                ]},
                {"number": 9_u64, "active": false, "locked": false, "staging": true, "environments": []}
            ]),
        );
        for version in [2, 4, 5] {
            provider.link(version, if version == 2 { "RollbackStore" } else { STORE });
        }
        provider.json(
            &format!("{STORE_PATH}/services"),
            &json!([{ "id": SERVICE }, { "id": "Shadow1" }]),
        );
        provider.json("resources/stores/config/RollbackStore/services", &json!([]));
        provider
    }

    fn write(&self, relative: &str, body: &str) {
        let path = self.root.path().join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn json(&self, relative: &str, body: &Value) {
        self.write(&format!("{relative}.json"), &body.to_string());
    }

    fn link(&self, version: u64, store: &str) {
        self.json(
            &format!("{VERSIONS}/{version}/resource"),
            &json!([{
                "resource_type": "config", "name": ALIAS, "resource_id": store, "id": "AliasLink"
            }]),
        );
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.path().join("log")).unwrap_or_default()
    }

    fn reset_log(&self) {
        self.write("log", "");
    }

    fn endpoint(&self, version: u64, name: &str) {
        self.json(
            &format!("{VERSIONS}/{version}/logging/https"),
            &json!([{"name": name}]),
        );
    }

    fn config(&self, store: &str, data: Value) {
        self.json(
            &format!("resources/stores/config/{store}/item/{ALIAS}"),
            &config_record(store, data),
        );
    }

    fn deploy(&self, staging: bool) -> DeployOutcome {
        self.json(
            VERSIONS,
            &json!([{"number": 2_u64, "active": false, "locked": false, "environments": []}]),
        );
        self.json(
            &format!("{VERSIONS}/2/package"),
            &json!({
                "service_id": SERVICE, "version": 2_u64, "metadata": {"files_hash": "0".repeat(128)}
            }),
        );
        self.link(2, STORE);
        fs::copy(
            self.root.path().join(format!("{VERSIONS}/2/resource.json")),
            self.root.path().join("reconciled-links"),
        )
        .unwrap();
        self.link(2, "OldStore");
        let release = tempfile::tempdir().expect("isolated release");
        let member = |relative: &str, value: &str| {
            fs::write(release.path().join(relative), value).expect("release member");
            json!({"path": relative, "sha256": encode_string(&Sha256::digest(value.as_bytes()))})
        };
        let metadata = json!({
            "format": 1_u64,
            "lifecycle_protocol": 1_u64,
            "source_revision": "a".repeat(40),
            "adapter": "fastly",
            "app_cli": member("app-cli", "synthetic app CLI"),
            "package": member("pkg.tar.gz", "synthetic Compute package"),
            "manifests": {
                "adapter": member("fastly.toml", "name='fixture'\nservice_id='Service1'\n"),
                "edgezero": member("edgezero.toml", "[app]\nname='fixture'\n")
            }
        });
        fs::write(release.path().join("release.json"), metadata.to_string())
            .expect("release metadata");
        let context = AdapterDeployContext {
            adapter_manifest_path: Some(release.path().join("fastly.toml")),
            application_manifest_path: Some(release.path().join("edgezero.toml")),
            application_release_root: Some(release.path().to_path_buf()),
            service_id: Some(SERVICE.to_owned()),
            staging,
            stores: DeployStoreIds {
                config: vec![ALIAS.to_owned()],
                ..DeployStoreIds::default()
            },
            ..AdapterDeployContext::default()
        };
        let environment = vec![(
            "EDGEZERO__STORES__CONFIG__APP_CONFIG__NAME".to_owned(),
            "SelectedStore".to_owned(),
        )];
        let exec = AdapterExecContext::new()
            .with_event_config(PROJECTION)
            .with_env(&environment);
        let ActionOutcome::Deploy(outcome) = FastlyCliAdapter
            .deploy(&context, &[], &exec)
            .expect("managed draft outcome")
        else {
            panic!("managed deploy must return a deploy outcome");
        };
        outcome
    }

    fn push(
        &self,
        endpoints: &[String],
        staging: bool,
        dry_run: bool,
    ) -> Result<Vec<String>, String> {
        FastlyCliAdapter.push_config_entries(
            self.root.path(),
            None,
            None,
            &ResolvedStoreId::new(ALIAS, "SelectedStore"),
            &[(ALIAS.to_owned(), "synthetic config".to_owned())],
            &AdapterPushContext::new().with_event_endpoints(endpoints, staging),
            dry_run,
        )
    }

    fn rollback(&self, staging: bool) -> Result<ActionOutcome, String> {
        let mut args = vec![
            "--service-id",
            SERVICE,
            "--version",
            if staging { "5" } else { "4" },
        ];
        if staging {
            args.push("--staging");
        } else {
            args.extend(["--rollback-to", "2"]);
        }
        FastlyCliAdapter.execute(
            AdapterAction::Rollback,
            &args.into_iter().map(str::to_owned).collect::<Vec<_>>(),
            &AdapterExecContext::new()
                .with_cwd(self.root.path())
                .with_event_config(PROJECTION),
        )
    }
}

fn config_record(store: &str, data: Value) -> Value {
    let envelope = BlobEnvelope::new(data, "2026-12-21T00:00:00Z".to_owned());
    json!({
        "item_key": ALIAS,
        "item_value": serde_json::to_string(&envelope).unwrap(),
        "store_id": store,
    })
}

fn project_endpoints(data: &Value) -> Result<Vec<String>, String> {
    serde_json::from_value(data["selected"].clone())
        .map_err(|_error| "invalid test selections".to_owned())
}

#[test]
fn active_push_cannot_target_an_unpublished_draft() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    let _remove_service = EnvOverride::remove("FASTLY_SERVICE_ID");
    provider.write("adapter/fastly.toml", "service_id='Service1'\n");
    provider.json(
        VERSIONS,
        &json!([
            {"number": 9_u64, "active": false, "locked": false, "staging": true, "environments": []}
        ]),
    );
    let endpoints = [ENDPOINT.to_owned()];
    let error = FastlyCliAdapter
        .push_config_entries(
            provider.root.path(),
            Some("adapter/fastly.toml"),
            None,
            &ResolvedStoreId::new(ALIAS, "SelectedStore"),
            &[(ALIAS.to_owned(), "synthetic config".to_owned())],
            &AdapterPushContext::new().with_event_endpoints(&endpoints, true),
            false,
        )
        .expect_err("draft is not a deployed staging consumer");
    assert!(
        error.contains("service Service1 has no deployed staging version"),
        "{error}"
    );
    assert!(!provider.log().contains("/resource") && !provider.log().contains("upsert"));
}

#[test]
fn push_checks_all_live_consumers_of_exact_store_and_case() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    provider.endpoint(4, ENDPOINT);
    provider.endpoint(5, "auctionresults");
    let endpoints = [ENDPOINT.to_owned()];

    let error = provider
        .push(&endpoints, false, false)
        .expect_err("same-store staging would lose events");
    assert!(
        error.contains("missing Fastly event logging endpoint") && error.contains("version 5"),
        "{error}"
    );
    assert!(!provider.log().contains("upsert"));
    assert!(!provider.log().contains("version/9"));

    provider.link(5, "OtherStore");
    provider.reset_log();
    let wrong_store = provider
        .push(&endpoints, true, false)
        .expect_err("--staging is not a store selector");
    assert!(
        wrong_store.contains("staging service Service1 version 5 does not link"),
        "{wrong_store}"
    );
    assert!(!provider.log().contains("upsert"));
    assert!(provider.push(&endpoints, false, false).unwrap()[0].contains("token's scope"));
    assert!(provider.log().contains("upsert"));
    assert!(!provider.log().contains("version/5/logging"));

    provider.link(5, STORE);
    provider.endpoint(5, ENDPOINT);
    provider.reset_log();
    let report = provider
        .push(&endpoints, true, false)
        .expect("verify staged and production");
    assert!(report[0].contains("staging version 5"));
    assert!(
        provider.log().contains("version/4/logging")
            && provider.log().contains("version/5/logging")
    );
}

#[test]
fn push_accepts_fastly_object_storage_on_the_selected_version() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    provider.link(5, "OtherStore");
    provider.json(
        &format!("{VERSIONS}/4/logging/fos"),
        &json!([{"name": ENDPOINT}]),
    );

    provider
        .push(&[ENDPOINT.to_owned()], false, false)
        .expect("Fastly Object Storage endpoint");
    assert!(provider.log().contains("upsert"));
}

#[test]
fn push_blocks_visible_sharing_and_unknown_but_inactive_skips_endpoint_lookups() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    provider.endpoint(4, ENDPOINT);
    provider.endpoint(5, ENDPOINT);
    let endpoints = [ENDPOINT.to_owned()];

    provider.json(
        &format!("{STORE_PATH}/services"),
        &json!([{"id": "OtherService"}]),
    );
    let error = provider
        .push(&endpoints, false, false)
        .expect_err("known sharing");
    assert!(
        error.contains("shared with additional visible services") && error.contains("OtherService"),
        "{error}"
    );
    assert!(!provider.log().contains("upsert"));

    provider.write(&format!("{STORE_PATH}/services.status"), "403");
    let unknown_sharing = provider
        .push(&endpoints, false, false)
        .expect_err("unknown sharing");
    assert!(
        unknown_sharing.contains("verification unavailable")
            && unknown_sharing.contains("cannot list linked services"),
        "{unknown_sharing}"
    );
    assert!(!provider.log().contains("upsert"));

    provider.write(&format!("{VERSIONS}/4/logging/https.status"), "403");
    let inaccessible = provider
        .push(&endpoints, false, false)
        .expect_err("inaccessible logging");
    assert!(
        inaccessible.contains("verification unavailable")
            && inaccessible.contains("cannot list logging"),
        "{inaccessible}"
    );
    assert!(!provider.log().contains("upsert"));

    provider.reset_log();
    let dry_run = provider.push(&endpoints, false, true).unwrap();
    assert!(
        dry_run
            .iter()
            .any(|line| line.contains("verification is deferred"))
    );
    assert_eq!(provider.log(), "");
    provider
        .push(&[], false, false)
        .expect("removal remains possible");
    assert!(provider.log().contains("upsert"));
    assert!(!provider.log().contains("GET "));
}

#[test]
fn rollback_stops_before_activation_when_resource_links_cannot_be_verified() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    provider.config("RollbackStore", json!({"selected": []}));
    provider.write(&format!("{VERSIONS}/2/resource.status"), "403");

    let error = provider
        .rollback(false)
        .expect_err("resource access denied");
    assert!(error.contains("cannot read resource links"), "{error}");
    let log = provider.log();
    assert!(!log.contains("fastly ") && !log.contains("PUT "));
}

#[test]
fn production_rollback_reads_the_explicit_link_and_never_activates_on_missing_or_unknown() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    let error = provider
        .rollback(false)
        .expect_err("linked config unavailable");
    assert!(
        error.contains("verification unavailable") && error.contains("RollbackStore"),
        "{error}"
    );
    assert!(!provider.log().contains("PUT "));
    provider.config("RollbackStore", json!({"selected": [ENDPOINT]}));
    let missing = provider
        .rollback(false)
        .expect_err("missing endpoint on rollback version");
    assert!(
        missing.contains("missing Fastly event logging endpoint") && missing.contains("version 2"),
        "{missing}"
    );
    assert!(!provider.log().contains("PUT "));

    provider.endpoint(2, ENDPOINT);
    let envelope = BlobEnvelope::new(
        json!({"selected": [ENDPOINT], "padding": "x".repeat(16_000)}),
        "2026-12-21T00:00:00Z".to_owned(),
    );
    let entries = prepare_fastly_config_entries(ALIAS, &serde_json::to_string(&envelope).unwrap())
        .expect("fixture must be chunkable");
    assert!(entries.len() > 1, "exercise linked-store chunk readback");
    for (key, value) in entries {
        provider.json(
            &format!("resources/stores/config/RollbackStore/item/{key}"),
            &json!({
                "item_key": key, "item_value": value, "store_id": "RollbackStore"
            }),
        );
    }
    assert!(
        matches!(provider.rollback(false).unwrap(), ActionOutcome::Rollback(outcome) if outcome.rolled_back_to == Some(2))
    );
    assert!(
        provider
            .log()
            .contains("PUT service/Service1/version/2/activate")
    );
    assert!(
        provider
            .log()
            .contains("GET service/Service1/version/2/resource\n")
    );
    assert!(
        !provider.log().contains("fastly "),
        "rollback action has no Fastly CLI"
    );
    assert!(!provider.log().contains("version/9"));
}

#[test]
fn rollback_paths_treat_a_version_without_the_alias_link_as_inactive() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    provider.json(
        &format!("{VERSIONS}/2/resource"),
        &json!([{
            "resource_type": "config", "name": "other_alias", "resource_id": "RollbackStore", "id": "OtherLink"
        }]),
    );
    assert!(
        matches!(provider.rollback(false).unwrap(), ActionOutcome::Rollback(outcome) if outcome.rolled_back_to == Some(2))
    );
    let rollback_log = provider.log();
    assert!(
        rollback_log.contains("GET service/Service1/version/2/resource\n")
            && rollback_log.contains("PUT service/Service1/version/2/activate"),
        "{rollback_log}"
    );
    assert!(
        !rollback_log.contains("/item/")
            && !rollback_log.contains("logging/")
            && !rollback_log.contains("/services"),
        "{rollback_log}"
    );

    provider.reset_log();
    provider.json(&format!("{VERSIONS}/4/resource"), &json!([]));
    provider
        .rollback(true)
        .expect("staging cleanup does not depend on a pre-events production version");
    let deactivation_log = provider.log();
    assert!(
        deactivation_log.contains("GET service/Service1/version/4/resource\n")
            && deactivation_log.contains("PUT service/Service1/version/5/deactivate/staging"),
        "{deactivation_log}"
    );
    assert!(!deactivation_log.contains("/item/"), "{deactivation_log}");

    provider.reset_log();
    provider.json(
        &format!("{VERSIONS}/2/resource"),
        &json!([
            {"resource_type": "config", "name": ALIAS, "resource_id": "RollbackStore", "id": "AliasLink"},
            {"resource_type": "config", "name": ALIAS, "resource_id": STORE, "id": "SecondLink"}
        ]),
    );
    let ambiguous = provider
        .rollback(false)
        .expect_err("an ambiguous inventory is not an absent link");
    assert!(
        ambiguous.contains("ambiguous version resource links"),
        "{ambiguous}"
    );
    assert!(!provider.log().contains("PUT "));
}

#[test]
fn repeated_production_pointers_must_agree_with_the_active_version() {
    let versions = super::parse_service_versions(
        r#"[
            {"number":1,"active":false,"locked":true,"environments":[{"active_version":2,"name":"production","service_id":"Service1"}]},
            {"number":2,"active":true,"locked":true,"environments":[{"active_version":2,"name":"production","service_id":"Service1"}]},
            {"number":3,"active":false,"locked":false,"environments":[]}
        ]"#,
    )
    .unwrap();
    let deployed = super::deployed_versions(SERVICE, &versions).unwrap();
    assert_eq!(deployed.version("production"), Some(2));
    let mut conflicting = versions;
    conflicting[0].environments[0].active_version = 1;
    assert!(super::deployed_versions(SERVICE, &conflicting).is_err());
    conflicting[1].environments[0].active_version = 1;
    assert!(super::deployed_versions(SERVICE, &conflicting).is_err());
}

#[test]
fn managed_deploy_checks_the_reconciled_draft_and_stops_if_linked_config_drifts() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    let item = format!("{STORE_PATH}/item/{ALIAS}");
    provider.config(STORE, json!({"selected": [ENDPOINT]}));

    let missing = provider
        .deploy(false)
        .failure
        .expect("target must exist in the draft");
    assert!(
        missing.contains("missing Fastly event logging endpoint") && missing.contains("version 2"),
        "{missing}"
    );
    assert!(provider.log().contains("resource-link create") && provider.log().contains(&item));
    assert!(!provider.log().contains("/activate") && !provider.log().contains("version stage"));

    provider.endpoint(2, ENDPOINT);
    provider.json(
        &format!("{STORE_PATH}/services"),
        &json!([{"id": "AnotherService"}]),
    );
    let shared = provider
        .deploy(true)
        .failure
        .expect("reconciliation must not introduce sharing");
    assert!(shared.contains("AnotherService"), "{shared}");
    assert!(!provider.log().contains("/activate") && !provider.log().contains("version stage"));

    provider.json(&format!("{STORE_PATH}/services"), &json!([]));
    provider.reset_log();
    provider.write(
        &format!("{item}.next"),
        &config_record(STORE, json!({"selected": [ENDPOINT], "changed": true})).to_string(),
    );
    let drift = provider
        .deploy(false)
        .failure
        .expect("the event snapshot must be checked again before activation");
    assert!(
        drift.contains("linked event configuration changed before publication"),
        "{drift}"
    );
    assert_eq!(provider.log().matches(&format!("GET {item}\n")).count(), 2);
    assert!(!provider.log().contains("/activate"));

    provider.reset_log();
    assert_eq!(provider.deploy(true).failure, None);
    assert!(
        provider
            .log()
            .contains("fastly service version stage --service-id=Service1 --version=2")
    );
}

#[test]
fn staging_deactivation_checks_remaining_production_config_but_not_inactive_endpoints() {
    let _guard = path_mutation_guard().lock().unwrap();
    let provider = Provider::new();
    provider.config(STORE, json!({"selected": [ENDPOINT]}));
    let error = provider
        .rollback(true)
        .expect_err("remaining production version misses target");
    assert!(
        error.contains("missing Fastly event logging endpoint") && error.contains("version 4"),
        "{error}"
    );
    assert!(!provider.log().contains("PUT "));

    provider.reset_log();
    provider.config(STORE, json!({"selected": []}));
    provider.rollback(true).expect("no endpoint lookups needed");
    assert!(
        provider
            .log()
            .contains("PUT service/Service1/version/5/deactivate/staging")
    );
    assert!(
        provider
            .log()
            .contains("GET service/Service1/version/4/resource\n")
    );
    assert!(
        !provider.log().contains("fastly "),
        "rollback action has no Fastly CLI"
    );
    assert!(!provider.log().contains("logging/") && !provider.log().contains("/services"));
}
