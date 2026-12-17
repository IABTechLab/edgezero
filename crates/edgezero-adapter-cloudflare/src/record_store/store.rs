//! `KvStore` implementation backed by sharded Cloudflare SQLite Durable Objects.

use edgezero_core::logging::BOOT_LOG_TARGET;
use edgezero_core::manifest::CLOUDFLARE_KV_SHARDS as SHARD_BINDING;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use edgezero_core::key_value_store::{KvError, KvPage, KvStore, KvStoreOpenFailure};
use edgezero_core::record_store::{
    Record, RecordBinding, RecordGeneration, RecordLayout, RecordPage, RecordPartition,
    RecordWrite, RecordWriteMode, RecordWriteOutcome,
};
use sha2::{Digest as _, Sha256};
use worker::durable::{ObjectNamespace, Stub};
use worker::js_sys::{Reflect, Uint8Array};
use worker::wasm_bindgen::JsValue;
use worker::{Env, Headers, Method, Request, RequestInit, Response};

use super::{
    CURSOR_VERSION, CursorMode, CursorScope, HEADER_GENERATION, HEADER_METADATA, HEADER_PROTOCOL,
    HEADER_ROLLBACK, HEADER_WRITE_META, INTERNAL_ORIGIN, InsertMeta, KeyRequest, ListRequest,
    ListResponse, MAX_BODY_BYTES, MAX_METADATA_BYTES, RECORD_FORMAT, SHARD_COUNT, ShardCursor,
    WireWriteMode, decode_cursor, encode_cursor, normalize_record_ttl_ms, record_binding_scope,
    shard_for_partition, shard_object_name,
};

/// Record-capable KV store backed by sharded Cloudflare SQLite Durable Objects
/// (`EdgeZeroRecordShard`).
pub struct CloudflareRecordStore {
    binding: Option<RecordBinding>,
    namespace: Namespace,
    scope_digest: String,
    store_name: String,
}

enum Namespace {
    Declared {
        env: Env,
        id: &'static str,
        opened: OnceLock<Result<ObjectNamespace, KvStoreOpenFailure>>,
    },
    Opened(ObjectNamespace),
}

impl CloudflareRecordStore {
    fn cursor_scope<'scope>(
        &'scope self,
        mode: CursorMode,
        prefix: &'scope str,
    ) -> CursorScope<'scope> {
        CursorScope {
            layout_id: self.layout_id(),
            layout_version: self.layout_version(),
            mode,
            prefix,
            store: &self.scope_digest,
        }
    }

    pub(crate) fn declared(
        env: &Env,
        id: &'static str,
        store_name: String,
        layout: Option<RecordLayout>,
    ) -> Result<Self, KvError> {
        if layout.is_some() {
            return Self::from_env(env, SHARD_BINDING, store_name, layout);
        }
        Ok(Self::new(
            Namespace::Declared {
                env: env.clone(),
                id,
                opened: OnceLock::new(),
            },
            SHARD_BINDING,
            store_name,
            None,
        ))
    }

    async fn delete_on_shard(&self, key: &str, shard: u16) -> Result<(), KvError> {
        let stub = self.stub_for_shard(shard)?;
        let req = build_json_request(
            "/v1/delete",
            &KeyRequest {
                key: key.to_owned(),
            },
        )?;
        let resp = fetch_shard(stub, req, KvError::MutationUncertain).await?;
        match resp.status_code() {
            204 => Ok(()),
            400 => Err(KvError::Validation("invalid delete request".to_owned())),
            _ => Err(mutation_error(&resp)),
        }
    }

    async fn exists_strong_in_partition(
        &self,
        key: &str,
        partition: &RecordPartition,
    ) -> Result<bool, KvError> {
        let shard = shard_for_partition(partition.prefix());
        let stub = self.stub_for_shard(shard)?;
        let req = build_json_request(
            "/v1/exists-strong",
            &KeyRequest {
                key: key.to_owned(),
            },
        )?;
        let resp = fetch_shard(stub, req, KvError::Unavailable).await?;
        match resp.status_code() {
            200 => Ok(true),
            404 => Ok(false),
            400 => Err(KvError::Validation(
                "invalid exists_strong request".to_owned(),
            )),
            _ => Err(KvError::Unavailable),
        }
    }

    /// Open a Cloudflare KV store (full-key routing without a record layout) against a Durable Object
    /// namespace binding in `env`.
    ///
    /// Performs probe-free binding validation (`idFromName` and `get` must be
    /// callable on the `env` property) without mutating or instantiating any
    /// Durable Object.
    ///
    /// # Errors
    /// Returns [`KvError::OpenFailed`] if the Durable Object binding is missing
    /// or not a Durable Object namespace.
    #[inline]
    pub fn from_env(
        env: &Env,
        do_binding: &str,
        store_name: String,
        layout: Option<RecordLayout>,
    ) -> Result<Self, KvError> {
        let namespace =
            open_do_namespace(env, do_binding).map_err(|reason| KvError::OpenFailed { reason })?;
        Ok(Self::new(
            Namespace::Opened(namespace),
            do_binding,
            store_name,
            layout,
        ))
    }

    async fn insert_on_shard(
        &self,
        key: &str,
        shard: u16,
        write: RecordWrite<'_>,
    ) -> Result<RecordWriteOutcome, KvError> {
        if write.body.len() > MAX_BODY_BYTES {
            return Err(KvError::LimitExceeded {
                message: format!("record body exceeds {MAX_BODY_BYTES} bytes"),
            });
        }
        let metadata = match write.metadata {
            Some(text) if !text.is_empty() => {
                if text.len() > MAX_METADATA_BYTES {
                    return Err(KvError::LimitExceeded {
                        message: format!("record metadata exceeds {MAX_METADATA_BYTES} bytes"),
                    });
                }
                Some(text.to_owned())
            }
            Some(_) | None => None,
        };
        let ttl_ms = normalize_record_ttl_ms(write.ttl)?;
        let (mode, expected_generation) = match write.mode {
            RecordWriteMode::Add => (WireWriteMode::Add, None),
            RecordWriteMode::Overwrite => (WireWriteMode::Overwrite, None),
            RecordWriteMode::IfGenerationMatch(gen_val) => (
                WireWriteMode::IfGenerationMatch,
                Some(gen_val.as_u64().to_string()),
            ),
        };
        let meta = InsertMeta {
            expected_generation,
            key: key.to_owned(),
            metadata,
            mode,
            ttl_ms,
        };
        let encoded_meta = serde_json::to_vec(&meta).map_err(|err| {
            KvError::Internal(anyhow::anyhow!("encode insert meta failed: {err}"))
        })?;
        let headers = Headers::new();
        headers
            .set(HEADER_WRITE_META, &URL_SAFE_NO_PAD.encode(encoded_meta))
            .map_err(|err| {
                KvError::Internal(anyhow::anyhow!("set write meta header failed: {err}"))
            })?;
        let body_len = u32::try_from(write.body.len()).map_err(|_err| KvError::LimitExceeded {
            message: format!("record body exceeds {MAX_BODY_BYTES} bytes"),
        })?;
        let body_js = Uint8Array::new_with_length(body_len);
        body_js.copy_from(write.body);
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(body_js.into()));
        let req = Request::new_with_init(&format!("{INTERNAL_ORIGIN}/v1/insert"), &init).map_err(
            |err| KvError::Internal(anyhow::anyhow!("build insert request failed: {err}")),
        )?;

        let stub = self.stub_for_shard(shard)?;
        let resp = fetch_shard(stub, req, KvError::MutationUncertain).await?;
        match resp.status_code() {
            204 => Ok(RecordWriteOutcome::Written),
            412 if mode != WireWriteMode::Overwrite => Ok(RecordWriteOutcome::PreconditionFailed),
            400 => Err(KvError::Validation(
                "invalid record write request".to_owned(),
            )),
            _ => Err(mutation_error(&resp)),
        }
    }

    // RecordLayout rejects empty IDs, reserving this identity for full-key routing.
    fn layout_id(&self) -> &str {
        self.binding
            .as_ref()
            .map_or("", |binding| binding.layout.id())
    }

    fn layout_version(&self) -> u32 {
        self.binding
            .as_ref()
            .map_or(0, |binding| binding.layout.version())
    }

    async fn list_shard(
        &self,
        shard: u16,
        prefix: &str,
        after_key: Option<String>,
        expected_instance: Option<String>,
        limit: usize,
    ) -> Result<ListResponse, KvError> {
        if let Some(key) = after_key.as_deref()
            && self.shard_for_key(key)? != shard
        {
            return Err(KvError::Validation(
                "record cursor position belongs to a different shard".to_owned(),
            ));
        }
        let stub = self.stub_for_shard(shard)?;
        let req = build_json_request(
            "/v1/list",
            &ListRequest {
                after_key,
                expected_instance,
                limit,
                prefix: prefix.to_owned(),
            },
        )?;
        let mut resp = fetch_shard(stub, req, KvError::Unavailable).await?;
        match resp.status_code() {
            200 => {
                let bytes = resp.bytes().await.map_err(|err| {
                    KvError::Internal(anyhow::anyhow!("read list response failed: {err}"))
                })?;
                serde_json::from_slice(&bytes).map_err(|err| {
                    KvError::Internal(anyhow::anyhow!("decode list response failed: {err}"))
                })
            }
            400 => Err(KvError::Validation(
                "invalid list request or cursor".to_owned(),
            )),
            _ => Err(KvError::Unavailable),
        }
    }

    async fn lookup_on_shard(&self, key: &str, shard: u16) -> Result<Option<Record>, KvError> {
        let stub = self.stub_for_shard(shard)?;
        let req = build_json_request(
            "/v1/lookup",
            &KeyRequest {
                key: key.to_owned(),
            },
        )?;
        let mut resp = fetch_shard(stub, req, KvError::Unavailable).await?;
        match resp.status_code() {
            200 => parse_lookup_response(&mut resp).await.map(Some),
            404 => Ok(None),
            400 => Err(KvError::Validation("invalid lookup request".to_owned())),
            _ => Err(KvError::Unavailable),
        }
    }

    fn new(
        namespace: Namespace,
        do_binding: &str,
        store_name: String,
        layout: Option<RecordLayout>,
    ) -> Self {
        let scope = record_binding_scope(do_binding, &store_name);
        let binding = layout.map(|rules| RecordBinding {
            format: RECORD_FORMAT.to_owned(),
            layout: rules,
            max_metadata_bytes: MAX_METADATA_BYTES,
            scope: scope.clone(),
        });
        let scope_digest = binding.as_ref().map_or_else(
            || URL_SAFE_NO_PAD.encode(Sha256::digest(scope.as_bytes())),
            RecordBinding::scope_digest,
        );
        Self {
            binding,
            namespace,
            scope_digest,
            store_name,
        }
    }

    fn records(&self) -> Result<&RecordBinding, KvError> {
        self.binding.as_ref().ok_or_else(|| KvError::Unsupported {
            operation: "records".to_owned(),
        })
    }

    fn shard_for_key(&self, key: &str) -> Result<u16, KvError> {
        match &self.binding {
            Some(binding) => Ok(shard_for_partition(binding.layout.resolve(key)?.prefix())),
            None => Ok(shard_for_partition(key)),
        }
    }

    fn stub_for_shard(&self, shard: u16) -> Result<Stub, KvError> {
        let name = shard_object_name(
            &self.store_name,
            self.layout_id(),
            self.layout_version(),
            shard,
        );
        let namespace = match &self.namespace {
            Namespace::Opened(namespace) => namespace,
            Namespace::Declared { env, id, opened } => opened
                .get_or_init(|| {
                    open_do_namespace(env, SHARD_BINDING)
                        .inspect_err(|reason| warn_declared_open_once(id, *reason))
                })
                .as_ref()
                .map_err(|reason| KvError::OpenFailed { reason: *reason })?,
        };
        let id = namespace.id_from_name(&name).map_err(|err| {
            KvError::Internal(anyhow::anyhow!("derive durable object id failed: {err}"))
        })?;
        id.get_stub().map_err(|err| {
            KvError::Internal(anyhow::anyhow!("open durable object stub failed: {err}"))
        })
    }
}

#[async_trait(?Send)]
impl KvStore for CloudflareRecordStore {
    #[inline]
    async fn delete(&self, key: &str) -> Result<(), KvError> {
        let shard = self.shard_for_key(key)?;
        self.delete_on_shard(key, shard).await
    }

    #[inline]
    async fn exists(&self, key: &str) -> Result<bool, KvError> {
        let shard = self.shard_for_key(key)?;
        Ok(self.lookup_on_shard(key, shard).await?.is_some())
    }

    #[inline]
    async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
        let shard = self.shard_for_key(key)?;
        Ok(self
            .lookup_on_shard(key, shard)
            .await?
            .map(|record| record.body))
    }

    #[inline]
    async fn list_keys_page(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<KvPage, KvError> {
        let scope = self.cursor_scope(CursorMode::Ordinary, prefix);
        let (shard, after_key, expected_instance) = match cursor {
            Some(raw) => {
                let decoded = decode_cursor(raw, scope, None)?;
                (decoded.shard, decoded.after_key, decoded.instance)
            }
            None => (0, None, None),
        };
        let resp = self
            .list_shard(shard, prefix, after_key, expected_instance, limit)
            .await?;
        for key in &resp.keys {
            if self.shard_for_key(key)? != shard {
                return Err(KvError::Internal(anyhow::anyhow!(
                    "ordinary listing returned a key from the wrong shard"
                )));
            }
        }
        let next_cursor = if let Some(next_after) = resp.next_after_key {
            Some(encode_cursor(&ShardCursor {
                after_key: Some(next_after),
                instance: resp.instance,
                layout_id: self.layout_id().to_owned(),
                layout_version: self.layout_version(),
                mode: CursorMode::Ordinary,
                prefix: prefix.to_owned(),
                shard,
                shard_count: SHARD_COUNT,
                store: self.scope_digest.clone(),
                version: CURSOR_VERSION,
            })?)
        } else if let Some(next_shard) = shard.checked_add(1)
            && next_shard < SHARD_COUNT
        {
            Some(encode_cursor(&ShardCursor {
                after_key: None,
                instance: None,
                layout_id: self.layout_id().to_owned(),
                layout_version: self.layout_version(),
                mode: CursorMode::Ordinary,
                prefix: prefix.to_owned(),
                shard: next_shard,
                shard_count: SHARD_COUNT,
                store: self.scope_digest.clone(),
                version: CURSOR_VERSION,
            })?)
        } else {
            None
        };
        Ok(KvPage {
            cursor: next_cursor,
            keys: resp.keys,
        })
    }

    #[inline]
    async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
        let shard = self.shard_for_key(key)?;
        let _outcome = self
            .insert_on_shard(
                key,
                shard,
                RecordWrite {
                    body: value.as_ref(),
                    metadata: None,
                    mode: RecordWriteMode::Overwrite,
                    ttl: None,
                },
            )
            .await?;
        Ok(())
    }

    #[inline]
    async fn put_bytes_with_ttl(
        &self,
        key: &str,
        value: Bytes,
        ttl: Duration,
    ) -> Result<(), KvError> {
        let shard = self.shard_for_key(key)?;
        let _outcome = self
            .insert_on_shard(
                key,
                shard,
                RecordWrite {
                    body: value.as_ref(),
                    metadata: None,
                    mode: RecordWriteMode::Overwrite,
                    ttl: Some(ttl),
                },
            )
            .await?;
        Ok(())
    }

    #[inline]
    fn record_binding(&self) -> Option<RecordBinding> {
        self.binding.clone()
    }

    #[inline]
    async fn record_delete(&self, key: &str, partition: &RecordPartition) -> Result<(), KvError> {
        self.records()?;
        self.delete_on_shard(key, shard_for_partition(partition.prefix()))
            .await
    }

    #[inline]
    async fn record_exists_strong(
        &self,
        key: &str,
        partition: &RecordPartition,
    ) -> Result<bool, KvError> {
        self.records()?;
        self.exists_strong_in_partition(key, partition).await
    }

    #[inline]
    async fn record_insert(
        &self,
        key: &str,
        partition: &RecordPartition,
        write: RecordWrite<'_>,
    ) -> Result<RecordWriteOutcome, KvError> {
        self.records()?;
        self.insert_on_shard(key, shard_for_partition(partition.prefix()), write)
            .await
    }

    #[inline]
    async fn record_list_partition(
        &self,
        partition: &RecordPartition,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<RecordPage, KvError> {
        let shard = shard_for_partition(partition.prefix());
        let binding = self.records()?;
        let scope = self.cursor_scope(CursorMode::Partition, partition.prefix());
        let (after_key, expected_instance) = match cursor {
            Some(raw) => {
                let decoded = decode_cursor(raw, scope, Some(shard))?;
                (decoded.after_key, decoded.instance)
            }
            None => (None, None),
        };
        let resp = self
            .list_shard(
                shard,
                partition.prefix(),
                after_key,
                expected_instance,
                limit,
            )
            .await?;
        for key in &resp.keys {
            let resolved = binding.layout.resolve(key)?;
            if resolved.prefix() != partition.prefix() {
                return Err(KvError::Internal(anyhow::anyhow!(
                    "partition listing returned key outside declared partition"
                )));
            }
        }
        let next_cursor = match resp.next_after_key {
            Some(next_after) => Some(encode_cursor(&ShardCursor {
                after_key: Some(next_after),
                instance: resp.instance,
                layout_id: self.layout_id().to_owned(),
                layout_version: self.layout_version(),
                mode: CursorMode::Partition,
                prefix: partition.prefix().to_owned(),
                shard,
                shard_count: SHARD_COUNT,
                store: self.scope_digest.clone(),
                version: CURSOR_VERSION,
            })?),
            None => None,
        };
        Ok(RecordPage {
            cursor: next_cursor,
            keys: resp.keys,
        })
    }

    #[inline]
    async fn record_lookup(
        &self,
        key: &str,
        partition: &RecordPartition,
    ) -> Result<Option<Record>, KvError> {
        self.records()?;
        self.lookup_on_shard(key, shard_for_partition(partition.prefix()))
            .await
    }
}

fn build_json_request<T>(path: &str, payload: &T) -> Result<Request, KvError>
where
    T: serde::Serialize,
{
    let encoded = serde_json::to_string(payload).map_err(|err| {
        KvError::Internal(anyhow::anyhow!("serialize shard request failed: {err}"))
    })?;
    let headers = Headers::new();
    headers
        .set("content-type", "application/json")
        .map_err(|err| KvError::Internal(anyhow::anyhow!("set content-type failed: {err}")))?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(JsValue::from_str(&encoded)));
    Request::new_with_init(&format!("{INTERNAL_ORIGIN}{path}"), &init)
        .map_err(|err| KvError::Internal(anyhow::anyhow!("build shard request failed: {err}")))
}

// A namespace binding proves the type, not the class. A different Durable
// Object's 404/204 must not be treated as authoritative absence/a commit.
async fn fetch_shard(stub: Stub, req: Request, failure: KvError) -> Result<Response, KvError> {
    if let Ok(response) = stub.fetch_with_request(req).await
        && response
            .headers()
            .get(HEADER_PROTOCOL)
            .ok()
            .flatten()
            .as_deref()
            == Some(RECORD_FORMAT)
    {
        return Ok(response);
    }
    Err(failure)
}

fn mutation_error(resp: &Response) -> KvError {
    // Only the shard's explicit rollback acknowledgement rules out a commit.
    if resp.status_code() == 500
        && resp
            .headers()
            .get(HEADER_ROLLBACK)
            .ok()
            .flatten()
            .as_deref()
            == Some("1")
    {
        KvError::Internal(anyhow::anyhow!("record shard transaction rolled back"))
    } else {
        KvError::MutationUncertain
    }
}

fn open_do_namespace(env: &Env, binding: &str) -> Result<ObjectNamespace, KvStoreOpenFailure> {
    let namespace = Reflect::get(env.as_ref(), &JsValue::from_str(binding))
        .map_err(|_err| KvStoreOpenFailure::Unavailable)?;
    if namespace.is_undefined() {
        return Err(KvStoreOpenFailure::MissingBinding);
    }
    if namespace.is_null() || !namespace.is_object() {
        return Err(KvStoreOpenFailure::InvalidConfiguration);
    }
    for method in ["idFromName", "get"] {
        let prop = Reflect::get(&namespace, &JsValue::from_str(method))
            .map_err(|_err| KvStoreOpenFailure::Unavailable)?;
        if !prop.is_function() {
            return Err(KvStoreOpenFailure::InvalidConfiguration);
        }
    }
    env.durable_object(binding)
        .map_err(|_err| KvStoreOpenFailure::Unavailable)
}

async fn parse_lookup_response(resp: &mut Response) -> Result<Record, KvError> {
    let raw_gen = resp
        .headers()
        .get(HEADER_GENERATION)
        .map_err(|err| KvError::Internal(anyhow::anyhow!("read gen header failed: {err}")))?
        .ok_or_else(|| KvError::Internal(anyhow::anyhow!("missing generation header")))?;
    let generation = raw_gen
        .parse::<u64>()
        .map(RecordGeneration::from_u64)
        .map_err(|_err| KvError::Internal(anyhow::anyhow!("malformed generation header")))?;
    let metadata = match resp
        .headers()
        .get(HEADER_METADATA)
        .map_err(|err| KvError::Internal(anyhow::anyhow!("read metadata header failed: {err}")))?
    {
        Some(encoded) if !encoded.is_empty() => {
            let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_err| {
                KvError::Internal(anyhow::anyhow!("malformed metadata header encoding"))
            })?;
            let text = String::from_utf8(bytes)
                .map_err(|_err| KvError::Internal(anyhow::anyhow!("non-utf8 metadata header")))?;
            if text.is_empty() { None } else { Some(text) }
        }
        Some(_) | None => None,
    };
    let body = resp
        .bytes()
        .await
        .map_err(|err| KvError::Internal(anyhow::anyhow!("read lookup body failed: {err}")))?;
    Ok(Record {
        body: Bytes::from(body),
        generation,
        metadata,
    })
}

fn warn_declared_open_once(id: &'static str, reason: KvStoreOpenFailure) {
    // Membership is bounded by compiled metadata IDs, never runtime-selected bindings.
    static WARNED: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let first = WARNED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id);
    if first {
        log::warn!(target: BOOT_LOG_TARGET, "declared Cloudflare KV store '{id}' failed to open: {reason}");
    }
}
