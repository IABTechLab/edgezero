//! Real workerd fixture. Run with records.test.mjs in this crate.
use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::time::Duration;

use edgezero_adapter_cloudflare::CloudflareRecordStore;
use edgezero_core::app::{App, Hooks, StoreMetadata, StoresMetadata};
use edgezero_core::context::RequestContext;
use edgezero_core::key_value_store::{KvError, KvStore as _};
use edgezero_core::manifest::{BakedManifest, Manifest};
use edgezero_core::record_store::{
    RecordGeneration, RecordKeyLayout, RecordLayout, RecordWrite, RecordWriteMode,
    RecordWriteOutcome, contract::assert_record_contract,
};
use edgezero_core::router::RouterService;
use edgezero_core::{EdgeError, action};
use worker::{Context, Env, Request, Response};

struct FixtureLayout;

impl RecordKeyLayout for FixtureLayout {
    fn id(&self) -> &str {
        "cloudflare-record-contract"
    }

    fn version(&self) -> u32 {
        1
    }

    fn validate(&self) -> Result<(), KvError> {
        Ok(())
    }

    fn partition_prefix<'a>(&self, key: &'a str) -> Result<&'a str, KvError> {
        key.find('/')
            .filter(|index| *index > 0 && *index + 1 < key.len())
            .map(|index| &key[..=index])
            .ok_or_else(|| KvError::Validation("invalid fixture record key".to_owned()))
    }

    fn validate_partition(&self, prefix: &str) -> Result<(), KvError> {
        if prefix.ends_with('/') && prefix.len() > 1 && prefix.matches('/').count() == 1 {
            Ok(())
        } else {
            Err(KvError::Validation("invalid fixture partition".to_owned()))
        }
    }
}

struct RecordsApp<const UNDECLARED: bool>;

impl<const UNDECLARED: bool> Hooks for RecordsApp<UNDECLARED> {
    fn configure(app: &mut App) -> Result<(), EdgeError> {
        app.require_record_store(
            if UNDECLARED { "undeclared" } else { "identity" },
            FixtureLayout,
        )?;
        Ok(())
    }

    fn manifest() -> BakedManifest {
        static MANIFEST: OnceLock<BakedManifest> = OnceLock::new();
        *MANIFEST.get_or_init(|| {
            Manifest::from_baked_json(
                r#"{
            "stores":{"kv":{"ids":["identity","cache","default"],"default":"cache"}}
        }"#,
            )
        })
    }

    fn routes() -> Result<RouterService, EdgeError> {
        Ok(RouterService::builder()
            .get("/records/contract", contract)
            .get("/records/generation", generation)
            .post("/records/race", race)
            .build())
    }

    fn stores() -> StoresMetadata {
        StoresMetadata {
            kv: Some(StoreMetadata {
                ids: &["identity", "cache", "default"],
                default: "cache",
            }),
            ..StoresMetadata::default()
        }
    }
}

fn write(mode: RecordWriteMode) -> RecordWrite<'static> {
    RecordWrite {
        body: b"value",
        metadata: None,
        ttl: None,
        mode,
    }
}

#[action]
async fn manual(ctx: RequestContext) -> Result<String, EdgeError> {
    let kv = ctx.kv_store_default().unwrap();
    assert!(matches!(
        kv.require_records(),
        Err(KvError::Unsupported { .. })
    ));
    kv.put_bytes("manual", b"ordinary".as_slice().into())
        .await?;
    Ok("manual-ok".to_owned())
}

#[action]
async fn contract(ctx: RequestContext) -> Result<String, EdgeError> {
    let kv = ctx.kv_store("identity").unwrap();
    assert_record_contract(&kv, "group/").await;
    // Manual wiring uses the literal name "default", not the manifest default.
    let named = ctx.kv_store("default").unwrap();
    assert_eq!(
        named.get_bytes("manual").await?.unwrap().as_ref(),
        b"ordinary"
    );
    let cache = ctx.kv_store_default().unwrap();
    assert!(!cache.exists("manual").await?);

    let limit = 1024 * 1024;
    let value = vec![42; limit];
    cache.put_bytes("limit", value.clone().into()).await?;
    for error in [
        cache
            .put_bytes("limit", vec![0; limit + 1].into())
            .await
            .unwrap_err(),
        cache
            .put_bytes_with_ttl("limit", vec![0; limit + 1].into(), Duration::from_secs(60))
            .await
            .unwrap_err(),
    ] {
        assert!(matches!(error, KvError::LimitExceeded { .. }));
        assert_eq!(
            EdgeError::from(error).status(),
            edgezero_core::http::StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(cache.get_bytes("limit").await?.unwrap().as_ref(), value);
    }
    cache.delete("limit").await?;
    let keys = ["key", "keys", "key/文"];
    for key in keys {
        cache
            .put_with_ttl(key, &key, Duration::from_secs(60))
            .await?;
        assert!(cache.exists(key).await?);
        assert_eq!(cache.get::<String>(key).await?.as_deref(), Some(key));
    }
    let mut listed = BTreeSet::new();
    let mut next = None;
    loop {
        let page = cache.list_keys_page("key", next.as_deref(), 1).await?;
        for key in page.keys {
            assert!(listed.insert(key));
        }
        next = page.cursor;
        if next.is_none() {
            break;
        }
    }
    assert_eq!(listed, BTreeSet::from(keys.map(str::to_owned)));
    for key in keys {
        cache.delete(key).await?;
        assert!(!cache.exists(key).await?);
    }
    assert!(matches!(
        cache.require_records(),
        Err(KvError::Unsupported { .. })
    ));
    let records = kv.require_records()?;
    let text = format!("文\0{}\0é", "x".repeat(1017));
    for body in [vec![], vec![0xfa; 1024 * 1024]] {
        records
            .insert(
                "文本/x",
                RecordWrite {
                    body: &body,
                    metadata: Some(&text),
                    ..write(RecordWriteMode::Overwrite)
                },
            )
            .await?;
        let found = records.lookup("文本/x").await?.unwrap();
        assert_eq!(found.body.as_ref(), body);
        assert_eq!(found.metadata.as_deref(), Some(text.as_str()));
    }
    let prefix = format!("{}/", "\"".repeat(510));
    let partition = records.partition(&prefix)?;
    let keys = [
        format!("{prefix}a"),
        format!("{prefix}b"),
        "alpha/1".into(),
        "beta/2".into(),
    ];
    for key in &keys {
        kv.put_bytes(key, Default::default()).await?;
    }
    let first = records.list_partition(&partition, None, 1).await?;
    assert_eq!(first.keys, keys[..1]);
    let second = records
        .list_partition(&partition, first.cursor.as_deref(), 1)
        .await?;
    assert_eq!(second.keys, keys[1..2]);
    assert!(second.cursor.is_none());

    let mut cursor = None;
    let mut all = BTreeSet::new();
    loop {
        let page = kv.list_keys_page("", cursor.as_deref(), 2).await?;
        for key in page.keys {
            assert!(all.insert(key));
        }
        cursor = page.cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(all, keys.into_iter().chain(["文本/x".to_owned()]).collect());
    Ok("contract-ok".to_owned())
}

#[action]
async fn generation(ctx: RequestContext) -> Result<String, EdgeError> {
    let records = ctx.kv_store("identity").unwrap().require_records()?;
    let row = records.lookup("race/key").await?.unwrap();
    Ok(row.generation.as_u64().to_string())
}

#[action]
async fn race(ctx: RequestContext) -> Result<String, EdgeError> {
    let records = ctx.kv_store("identity").unwrap().require_records()?;
    let mode = match ctx.headers().get("x-gen") {
        None => RecordWriteMode::Add,
        Some(raw) => RecordWriteMode::IfGenerationMatch(RecordGeneration::from_u64(
            raw.to_str().unwrap().parse().unwrap(),
        )),
    };
    let outcome = records.insert("race/key", write(mode)).await?;
    Ok(format!("{outcome:?}"))
}

async fn faults(env: &Env) -> Result<(), KvError> {
    let layout = RecordLayout::new(FixtureLayout)?;
    let open = |binding| {
        CloudflareRecordStore::from_env(env, binding, "faults".into(), Some(layout.clone()))
    };
    for binding in ["missing", "fixture_config"] {
        assert!(matches!(open(binding), Err(KvError::OpenFailed { .. })));
    }
    let part = layout.partition("fault/")?;
    let foreign = open("FOREIGN")?;
    let add = write(RecordWriteMode::Add);
    assert!(matches!(
        foreign.record_exists_strong("fault/key", &part).await,
        Err(KvError::Unavailable)
    ));
    assert!(matches!(
        foreign.record_lookup("fault/key", &part).await,
        Err(KvError::Unavailable)
    ));
    assert!(matches!(
        foreign.record_insert("fault/key", &part, add).await,
        Err(KvError::MutationUncertain)
    ));
    assert!(matches!(
        foreign.delete("fault/key").await,
        Err(KvError::MutationUncertain)
    ));

    let store = open("FAULTS")?;
    assert!(store.record_lookup("fault/commit", &part).await?.is_none());
    assert!(matches!(
        store.record_insert("fault/commit", &part, add).await,
        Err(KvError::MutationUncertain)
    ));
    assert!(!store.record_exists_strong("fault/commit", &part).await?);
    let ttl = RecordWrite {
        ttl: Some(Duration::from_secs(3600)),
        ..add
    };
    // Alarm failure must roll back both the row and the generation allocator.
    assert!(matches!(
        store.record_insert("fault/alarm", &part, ttl).await,
        Err(KvError::Internal(_))
    ));
    assert!(!store.record_exists_strong("fault/alarm", &part).await?);
    assert_eq!(
        store.record_insert("fault/alarm", &part, ttl).await?,
        RecordWriteOutcome::Written
    );
    assert_eq!(
        store
            .record_lookup("fault/alarm", &part)
            .await?
            .unwrap()
            .generation
            .as_u64(),
        1
    );
    assert_eq!(
        store.record_insert("fault/alarm", &part, add).await?,
        RecordWriteOutcome::PreconditionFailed
    );

    store.record_insert("fault/extra", &part, add).await?;
    let cursor = store
        .record_list_partition(&part, None, 1)
        .await?
        .cursor
        .unwrap();
    let replay = store.record_list_partition(&part, Some(&cursor), 1).await?;
    assert_eq!(
        store.record_list_partition(&part, Some(&cursor), 1).await?,
        replay
    );
    store
        .record_insert("fault/new-instance", &part, add)
        .await?;
    assert!(matches!(
        store.record_list_partition(&part, Some(&cursor), 1).await,
        Err(KvError::Validation(_))
    ));
    store.record_insert("fault/precision", &part, add).await?;
    let precise = store
        .record_lookup("fault/precision", &part)
        .await?
        .unwrap()
        .generation;
    assert_eq!(precise.as_u64(), 9007199254740993);
    assert_eq!(
        store
            .record_insert(
                "fault/precision",
                &part,
                write(RecordWriteMode::IfGenerationMatch(precise))
            )
            .await?,
        RecordWriteOutcome::Written
    );
    assert!(matches!(
        store.record_insert("fault/max", &part, add).await,
        Err(KvError::Internal(_))
    ));
    assert!(!store.record_exists_strong("fault/max", &part).await?);
    Ok(())
}

pub async fn dispatch(req: Request, env: Env, ctx: Context) -> worker::Result<Response> {
    match req.path().as_str() {
        "/records/manual" => {
            let app = App::new(
                RouterService::builder()
                    .get("/records/manual", manual)
                    .build(),
            );
            edgezero_adapter_cloudflare::request::CloudflareService::new(&app)
                .with_kv("EDGEZERO_RECORD_SHARDS")
                .require_kv()
                .dispatch(req, env, ctx)
                .await
        }
        "/records/faults" => {
            faults(&env).await.unwrap();
            Response::ok("faults-ok")
        }
        "/records/undeclared" => {
            edgezero_adapter_cloudflare::run_app::<RecordsApp<true>>(req, env, ctx).await
        }
        "/records/undeclared-retained" => {
            let app =
                App::build::<RecordsApp<true>>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
                    .unwrap();
            edgezero_adapter_cloudflare::dispatch_app::<RecordsApp<true>>(&app, req, env, ctx).await
        }
        _ => edgezero_adapter_cloudflare::run_app::<RecordsApp<false>>(req, env, ctx).await,
    }
}
