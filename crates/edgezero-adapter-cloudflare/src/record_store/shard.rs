//! SQLite-backed Durable Object shard for Cloudflare native records.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::prelude::wasm_bindgen;
use worker::js_sys::{
    self, Array, ArrayBuffer, Function, Math, Number, Promise, Reflect, Uint8Array,
};
use worker::wasm_bindgen::closure::Closure;
use worker::wasm_bindgen::{JsCast as _, JsValue};
use worker::wasm_bindgen_futures::{JsFuture, future_to_promise};
use worker::worker_sys::web_sys::{Request as SysRequest, Response as SysResponse};
use worker::{Headers, Request, Response, Result as WorkerResult};

use super::{
    HEADER_GENERATION, HEADER_METADATA, HEADER_PROTOCOL, HEADER_ROLLBACK, HEADER_WRITE_META,
    InsertMeta, KeyRequest, ListRequest, ListResponse, MAX_BODY_BYTES, MAX_METADATA_BYTES,
    MAX_TTL_MS, RECORD_FORMAT, WireWriteMode, prefix_upper_bound,
};

const SCHEMA_VERSION: i64 = 1;
const SWEEP_BATCH_ROWS: i64 = 256;
const SWEEP_MIN_INTERVAL_MS: i64 = 60_000;

/// Cloudflare SQLite Durable Object backing one shard of an `EdgeZero`
/// record-capable KV store.
///
/// Re-exported by generated Cloudflare Worker crates so Wrangler can bind
/// `class_name = "EdgeZeroRecordShard"` with `new_sqlite_classes`.
#[wasm_bindgen]
#[derive(Debug)]
pub struct EdgeZeroRecordShard {
    handle: ShardHandle,
}

#[wasm_bindgen]
#[expect(
    clippy::missing_inline_in_public_items,
    reason = "externally exported wasm-bindgen Durable Object methods ignore #[inline]"
)]
impl EdgeZeroRecordShard {
    /// Handle scheduled Durable Object alarms for bounded expiry sweeps.
    #[wasm_bindgen(js_name = alarm)]
    pub fn alarm(&self) -> Promise {
        let handle = self.handle.clone();
        future_to_promise(async move {
            let result = handle.run_alarm().await;
            if result.is_err() {
                handle.check_alarm.set(true);
            }
            result
                .map(|resp| JsValue::from(SysResponse::from(resp)))
                .map_err(JsValue::from)
        })
    }

    /// Handle internal shard RPC requests dispatched by `CloudflareRecordStore`.
    #[wasm_bindgen(js_name = fetch)]
    pub fn fetch(&self, req: JsValue) -> Promise {
        let handle = self.handle.clone();
        future_to_promise(async move {
            let web_req = req
                .dyn_into::<SysRequest>()
                .map_err(|_err| JsValue::from_str("expected Request"))?;
            handle
                .run_fetch(Request::from(web_req))
                .await
                .map(|resp| JsValue::from(SysResponse::from(resp)))
                .map_err(JsValue::from)
        })
    }

    /// Construct a Durable Object shard instance from Cloudflare's `state` and `env`.
    ///
    /// Accesses `state.storage` via JS property reflection rather than
    /// `instanceof DurableObjectState` so it works cleanly under both hosted
    /// Cloudflare Workers and Miniflare's local Durable Object wrapper proxy.
    ///
    /// # Errors
    /// Returns a JS error if `state.storage` is missing or not an object.
    #[wasm_bindgen(constructor)]
    pub fn new(state: &JsValue, _env: &JsValue) -> Result<Self, JsValue> {
        let storage_js = Reflect::get(state, &JsValue::from_str("storage"))?;
        if storage_js.is_null() || storage_js.is_undefined() || !storage_js.is_object() {
            return Err(JsValue::from_str("expected DurableObjectState.storage"));
        }
        Ok(Self {
            handle: ShardHandle {
                check_alarm: Rc::new(Cell::new(true)),
                storage_js,
            },
        })
    }
}

#[derive(Clone, Debug)]
struct ShardHandle {
    check_alarm: Rc<Cell<bool>>,
    storage_js: JsValue,
}

#[derive(Clone)]
struct JsSql {
    sql_js: JsValue,
}

enum SqlVal {
    Blob(Vec<u8>),
    Integer(i64),
    Null,
    String(String),
}

struct ShardMeta {
    allocator: u64,
    instance: String,
}

enum ShardError {
    BadRequest(String),
    Internal(String),
    NotFound,
    PreconditionFailed,
    RolledBack(String),
}

enum InsertOutcome {
    PreconditionFailed,
    Written,
}

impl JsSql {
    fn exec(&self, query: &str, params: &[SqlVal]) -> Result<Vec<Vec<SqlVal>>, ShardError> {
        let exec_fn = Reflect::get(&self.sql_js, &JsValue::from_str("exec"))
            .map_err(|err| ShardError::Internal(format!("lookup sql.exec failed: {err:?}")))?
            .dyn_into::<Function>()
            .map_err(|_err| ShardError::Internal("storage.sql.exec is not callable".to_owned()))?;

        let args = Array::new();
        args.push(&JsValue::from_str(query));
        for param in params {
            args.push(&sql_val_to_js(param)?);
        }
        let cursor = exec_fn
            .apply(&self.sql_js, &args)
            .map_err(|err| ShardError::Internal(format!("sqlite exec failed: {err:?}")))?;
        let raw_fn = Reflect::get(&cursor, &JsValue::from_str("raw"))
            .map_err(|err| ShardError::Internal(format!("lookup cursor.raw failed: {err:?}")))?
            .dyn_into::<Function>()
            .map_err(|_err| ShardError::Internal("cursor.raw is not callable".to_owned()))?;
        let raw_iter = raw_fn
            .call0(&cursor)
            .map_err(|err| ShardError::Internal(format!("cursor.raw() failed: {err:?}")))?;
        // Stepping a SQLite cursor can throw even after exec() succeeded.
        let rows = js_sys::try_iter(&raw_iter)
            .map_err(|err| ShardError::Internal(format!("open SQL iterator failed: {err:?}")))?
            .ok_or_else(|| ShardError::Internal("expected SQL iterator".to_owned()))?;
        let mut out = Vec::new();
        for row_result in rows {
            let cols_js = row_result
                .map_err(|err| ShardError::Internal(format!("read SQL row failed: {err:?}")))?
                .dyn_into::<Array>()
                .map_err(|_err| ShardError::Internal("expected SQL row array".to_owned()))?;
            let mut row = Vec::with_capacity(usize::try_from(cols_js.length()).unwrap_or(0));
            for col in cols_js.iter() {
                row.push(js_to_sql_val(col)?);
            }
            out.push(row);
        }
        Ok(out)
    }

    fn from_storage(storage_js: &JsValue) -> Result<Self, ShardError> {
        let sql_js = Reflect::get(storage_js, &JsValue::from_str("sql"))
            .map_err(|err| ShardError::Internal(format!("lookup storage.sql failed: {err:?}")))?;
        if sql_js.is_null() || sql_js.is_undefined() || !sql_js.is_object() {
            return Err(ShardError::Internal(
                "Durable Object storage.sql unavailable (requires new_sqlite_classes migration)"
                    .to_owned(),
            ));
        }
        Ok(Self { sql_js })
    }
}

impl ShardHandle {
    async fn handle_delete(&self, mut req: Request) -> Result<Response, ShardError> {
        let body: KeyRequest = parse_json_body(&mut req).await?;
        validate_key(&body.key)?;
        let key = body.key;
        self.transaction(move |sql| Ok((delete_tx(sql, &key)?, None)))
            .await?;
        empty_response(204)
    }

    async fn handle_exists_strong(&self, mut req: Request) -> Result<Response, ShardError> {
        let body: KeyRequest = parse_json_body(&mut req).await?;
        validate_key(&body.key)?;
        let sql = JsSql::from_storage(&self.storage_js)?;
        if read_meta_if_present(&sql)?.is_none() {
            return Err(ShardError::NotFound);
        }
        let rows = sql.exec(
            "SELECT 1 FROM edgezero_rows WHERE key = ? LIMIT 1",
            &[SqlVal::String(body.key)],
        )?;
        if rows.is_empty() {
            Err(ShardError::NotFound)
        } else {
            empty_response(200)
        }
    }

    async fn handle_insert(&self, mut req: Request) -> Result<Response, ShardError> {
        let raw_meta = req
            .headers()
            .get(HEADER_WRITE_META)
            .map_err(|err| ShardError::BadRequest(format!("read write meta header failed: {err}")))?
            .ok_or_else(|| ShardError::BadRequest("missing write metadata header".to_owned()))?;
        let meta_bytes = URL_SAFE_NO_PAD.decode(raw_meta).map_err(|_err| {
            ShardError::BadRequest("malformed write metadata encoding".to_owned())
        })?;
        let meta: InsertMeta = serde_json::from_slice(&meta_bytes)
            .map_err(|_err| ShardError::BadRequest("malformed write metadata json".to_owned()))?;
        validate_key(&meta.key)?;
        let body = req
            .bytes()
            .await
            .map_err(|err| ShardError::BadRequest(format!("read insert body failed: {err}")))?;
        if body.len() > MAX_BODY_BYTES {
            return Err(ShardError::BadRequest(format!(
                "record body exceeds {MAX_BODY_BYTES} bytes"
            )));
        }
        let metadata = match meta.metadata {
            Some(text) if !text.is_empty() => {
                if text.len() > MAX_METADATA_BYTES {
                    return Err(ShardError::BadRequest(format!(
                        "record metadata exceeds {MAX_METADATA_BYTES} bytes"
                    )));
                }
                Some(text)
            }
            Some(_) | None => None,
        };
        let ttl_ms = match meta.ttl_ms {
            Some(ms) => {
                if ms == 0 || ms > MAX_TTL_MS {
                    return Err(ShardError::BadRequest(format!(
                        "record ttl_ms must be between 1 and {MAX_TTL_MS}"
                    )));
                }
                Some(
                    i64::try_from(ms)
                        .map_err(|_err| ShardError::BadRequest("ttl_ms overflow".to_owned()))?,
                )
            }
            None => None,
        };
        let expected_gen = match (meta.mode, meta.expected_generation.as_deref()) {
            (WireWriteMode::IfGenerationMatch, Some(raw_gen)) => {
                Some(raw_gen.parse::<u64>().map_err(|_err| {
                    ShardError::BadRequest("invalid expected generation".to_owned())
                })?)
            }
            (WireWriteMode::IfGenerationMatch, None) => {
                return Err(ShardError::BadRequest(
                    "missing expected generation for if-generation-match".to_owned(),
                ));
            }
            (WireWriteMode::Add | WireWriteMode::Overwrite, Some(_)) => {
                return Err(ShardError::BadRequest(
                    "unexpected generation for non-CAS write".to_owned(),
                ));
            }
            (WireWriteMode::Add | WireWriteMode::Overwrite, None) => None,
        };

        let key = meta.key;
        let mode = meta.mode;
        let outcome = self
            .transaction(move |sql| {
                let outcome = insert_tx(
                    sql,
                    &key,
                    &body,
                    metadata.as_deref(),
                    mode,
                    expected_gen,
                    ttl_ms,
                )?;
                // A duplicate Add can be the only traffic on a shard with a
                // stranded expired row. Repair the alarm on conflicts as well.
                Ok((outcome, min_expiry(sql)?))
            })
            .await?;
        match outcome {
            InsertOutcome::PreconditionFailed => Err(ShardError::PreconditionFailed),
            InsertOutcome::Written => empty_response(204),
        }
    }

    async fn handle_list(&self, mut req: Request) -> Result<Response, ShardError> {
        let body: ListRequest = parse_json_body(&mut req).await?;
        if body.limit == 0 || body.limit > 1_000 {
            return Err(ShardError::BadRequest("invalid list limit".to_owned()));
        }
        let sql = JsSql::from_storage(&self.storage_js)?;
        let Some(meta) = read_meta_if_present(&sql)? else {
            if body.expected_instance.is_some() {
                return Err(ShardError::BadRequest(
                    "cursor references an unknown shard instance".to_owned(),
                ));
            }
            return json_response(&ListResponse {
                instance: None,
                keys: Vec::new(),
                next_after_key: None,
            });
        };
        if let Some(expected) = body.expected_instance.as_deref()
            && expected != meta.instance
        {
            return Err(ShardError::BadRequest(
                "cursor shard instance mismatch".to_owned(),
            ));
        }

        let upper = prefix_upper_bound(&body.prefix);
        let mut clauses: Vec<&str> = Vec::with_capacity(3);
        let mut params: Vec<SqlVal> = Vec::with_capacity(4);
        if let Some(after) = body.after_key {
            clauses.push("key > ?");
            params.push(SqlVal::String(after));
        } else {
            clauses.push("key >= ?");
            params.push(SqlVal::String(body.prefix.clone()));
        }
        if let Some(upper_bound) = upper {
            clauses.push("key < ?");
            params.push(SqlVal::String(upper_bound));
        }
        clauses.push("(expires_at_ms IS NULL OR expires_at_ms > ?)");
        params.push(SqlVal::Integer(now_ms()));

        let fetch_limit = i64::try_from(body.limit.saturating_add(1))
            .map_err(|_err| ShardError::BadRequest("list limit overflow".to_owned()))?;
        params.push(SqlVal::Integer(fetch_limit));

        let query = format!(
            "SELECT key FROM edgezero_rows WHERE {} ORDER BY key ASC LIMIT ?",
            clauses.join(" AND ")
        );
        let raw_rows = sql.exec(&query, &params)?;
        let mut rows: Vec<String> = Vec::with_capacity(raw_rows.len());
        for cols in raw_rows {
            let Some(SqlVal::String(key)) = cols.into_iter().next() else {
                return Err(ShardError::Internal(
                    "unexpected key column type".to_owned(),
                ));
            };
            if !key.starts_with(&body.prefix) {
                return Err(ShardError::Internal(
                    "prefix query returned out-of-range key".to_owned(),
                ));
            }
            rows.push(key);
        }

        let has_more = rows.len() > body.limit;
        rows.truncate(body.limit);
        let next_after_key = if has_more { rows.last().cloned() } else { None };

        json_response(&ListResponse {
            instance: Some(meta.instance),
            keys: rows,
            next_after_key,
        })
    }

    async fn handle_lookup(&self, mut req: Request) -> Result<Response, ShardError> {
        let body: KeyRequest = parse_json_body(&mut req).await?;
        validate_key(&body.key)?;
        let sql = JsSql::from_storage(&self.storage_js)?;
        if read_meta_if_present(&sql)?.is_none() {
            return Err(ShardError::NotFound);
        }
        let rows = sql.exec(
            "SELECT body, metadata, generation FROM edgezero_rows WHERE key = ? AND (expires_at_ms IS NULL OR expires_at_ms > ?) LIMIT 1",
            &[SqlVal::String(body.key), SqlVal::Integer(now_ms())],
        )?;
        let Some(cols) = rows.into_iter().next() else {
            return Err(ShardError::NotFound);
        };
        let mut iter = cols.into_iter();
        let Some(SqlVal::Blob(body_bytes)) = iter.next() else {
            return Err(ShardError::Internal(
                "unexpected body column type".to_owned(),
            ));
        };
        let metadata = match iter.next() {
            Some(SqlVal::String(text)) if !text.is_empty() => Some(text),
            Some(SqlVal::Null | SqlVal::String(_)) | None => None,
            _ => {
                return Err(ShardError::Internal(
                    "unexpected metadata column type".to_owned(),
                ));
            }
        };
        let Some(SqlVal::String(generation)) = iter.next() else {
            return Err(ShardError::Internal(
                "unexpected generation column type".to_owned(),
            ));
        };

        let headers = Headers::new();
        headers
            .set(HEADER_GENERATION, &generation)
            .map_err(|err| ShardError::Internal(format!("set gen header failed: {err}")))?;

        if let Some(meta_text) = metadata {
            headers
                .set(
                    HEADER_METADATA,
                    &URL_SAFE_NO_PAD.encode(meta_text.as_bytes()),
                )
                .map_err(|err| ShardError::Internal(format!("set meta header failed: {err}")))?;
        }
        Response::from_bytes(body_bytes)
            .map(|resp| resp.with_headers(headers))
            .map_err(|err| ShardError::Internal(format!("build lookup response failed: {err}")))
    }

    // Cloudflare can abandon an alarm after repeated handler failures. On
    // wake or after such a failure, repair it even if traffic is read-only.
    async fn repair_alarm(&self) -> Result<(), ShardError> {
        if self.check_alarm.get() {
            let sql = JsSql::from_storage(&self.storage_js)?;
            if has_table(&sql, "edgezero_rows")? {
                self.transaction(|db| Ok(((), min_expiry(db)?))).await?;
            }
            self.check_alarm.set(false);
        }
        Ok(())
    }

    async fn run_alarm(&self) -> WorkerResult<Response> {
        self.transaction(|sql| Ok(((), sweep_expired_tx(sql)?)))
            .await
            .map_err(|err| worker::Error::RustError(shard_error_message(&err)))?;
        Response::empty()
    }

    async fn run_fetch(&self, req: Request) -> WorkerResult<Response> {
        self.repair_alarm()
            .await
            .map_err(|err| worker::Error::RustError(shard_error_message(&err)))?;
        let path = req.path();
        let result = match path.as_str() {
            "/v1/lookup" => self.handle_lookup(req).await,
            "/v1/exists-strong" => self.handle_exists_strong(req).await,
            "/v1/insert" => self.handle_insert(req).await,
            "/v1/delete" => self.handle_delete(req).await,
            "/v1/list" => self.handle_list(req).await,
            _ => Err(ShardError::NotFound),
        };
        let mut response = match result {
            Ok(resp) => Ok(resp),
            Err(ShardError::NotFound) => Response::error("not found", 404),
            Err(ShardError::PreconditionFailed) => Response::error("precondition failed", 412),
            Err(ShardError::BadRequest(msg)) => Response::error(msg, 400),
            Err(ShardError::Internal(msg)) => Response::error(msg, 500),
            Err(ShardError::RolledBack(msg)) => {
                let headers = Headers::new();
                headers.set(HEADER_ROLLBACK, "1")?;
                Ok(Response::error(msg, 500)?.with_headers(headers))
            }
        }?;
        response.headers_mut().set(HEADER_PROTOCOL, RECORD_FORMAT)?;
        Ok(response)
    }

    // SQLite SQL uses the active storage transaction. Await the alarm write
    // inside that same transaction so neither change can commit on its own.
    async fn transaction<T, F>(&self, action: F) -> Result<T, ShardError>
    where
        T: 'static,
        F: FnOnce(&JsSql) -> Result<(T, Option<i64>), ShardError> + 'static,
    {
        let tx = Reflect::get(&self.storage_js, &JsValue::from_str("transaction"))
            .map_err(|err| ShardError::Internal(format!("lookup transaction failed: {err:?}")))?
            .dyn_into::<Function>()
            .map_err(|_err| {
                ShardError::Internal("storage.transaction is not callable".to_owned())
            })?;
        let sql = JsSql::from_storage(&self.storage_js)?;
        let slot = Rc::new(RefCell::new(None));
        let slot_in = Rc::clone(&slot);
        let callback = Closure::once(move |txn: JsValue| {
            future_to_promise(async move {
                let outcome = async {
                    let (value, next_expiry) = action(&sql)?;
                    if let Some(expiry) = next_expiry {
                        schedule_expiry(&txn, expiry).await?;
                    }
                    Ok(value)
                }
                .await;
                let rollback = outcome.is_err();
                *slot_in.borrow_mut() = Some(outcome);
                if rollback {
                    Err(JsValue::from_str("edgezero-tx-rollback"))
                } else {
                    Ok(JsValue::UNDEFINED)
                }
            })
        });
        let promise = tx
            .call1(&self.storage_js, callback.as_ref())
            .and_then(JsValue::dyn_into::<Promise>)
            .map_err(|err| ShardError::Internal(format!("start transaction failed: {err:?}")))?;
        let result = JsFuture::from(promise).await;
        // A successful callback alone does not acknowledge a commit.
        match (result, slot.take()) {
            (Err(_), Some(Err(ShardError::Internal(msg)))) => Err(ShardError::RolledBack(msg)),
            (_, Some(Err(err))) => Err(err),
            (Err(err), _) => Err(ShardError::Internal(format!("transaction failed: {err:?}"))),
            (Ok(_), Some(Ok(value))) => Ok(value),
            (Ok(_), None) => Err(ShardError::Internal(
                "transaction returned without running callback".to_owned(),
            )),
        }
    }
}

async fn schedule_expiry(txn: &JsValue, expiry: i64) -> Result<(), ShardError> {
    let now = now_ms();
    // Coalesce future deadlines, never throttle a backlog to one batch/minute.
    let desired = if expiry <= now {
        now
    } else {
        expiry.max(now.saturating_add(SWEEP_MIN_INTERVAL_MS))
    };
    if get_alarm(txn)
        .await?
        .is_none_or(|current| desired < current)
    {
        set_alarm(txn, desired).await?;
    }
    Ok(())
}

fn delete_tx(sql: &JsSql, key: &str) -> Result<(), ShardError> {
    if read_meta_if_present(sql)?.is_none() {
        return Ok(());
    }
    sql.exec(
        "DELETE FROM edgezero_rows WHERE key = ?",
        &[SqlVal::String(key.to_owned())],
    )?;
    Ok(())
}

fn ensure_meta_tx(sql: &JsSql) -> Result<ShardMeta, ShardError> {
    if let Some(meta) = read_meta_if_present(sql)? {
        return Ok(meta);
    }
    sql.exec(
        "CREATE TABLE edgezero_meta (
            singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
            schema_version INTEGER NOT NULL,
            instance TEXT NOT NULL,
            allocator TEXT NOT NULL
        )",
        &[],
    )?;
    sql.exec(
        "CREATE TABLE edgezero_rows (
            key TEXT PRIMARY KEY,
            body BLOB NOT NULL,
            metadata TEXT,
            generation TEXT NOT NULL,
            expires_at_ms INTEGER
        )",
        &[],
    )?;
    sql.exec(
        "CREATE INDEX edgezero_rows_expiry ON edgezero_rows (expires_at_ms) WHERE expires_at_ms IS NOT NULL",
        &[],
    )?;
    let instance = random_instance_id();
    sql.exec(
        "INSERT INTO edgezero_meta (singleton, schema_version, instance, allocator) VALUES (1, ?, ?, '0')",
        &[SqlVal::Integer(SCHEMA_VERSION), SqlVal::String(instance.clone())],
    )?;
    Ok(ShardMeta {
        allocator: 0,
        instance,
    })
}

async fn get_alarm(storage_js: &JsValue) -> Result<Option<i64>, ShardError> {
    let get_fn = Reflect::get(storage_js, &JsValue::from_str("getAlarm"))
        .map_err(|err| ShardError::Internal(format!("lookup getAlarm failed: {err:?}")))?
        .dyn_into::<Function>()
        .map_err(|_err| ShardError::Internal("storage.getAlarm is not callable".to_owned()))?;
    let promise = get_fn
        .call0(storage_js)
        .map_err(|err| ShardError::Internal(format!("getAlarm call failed: {err:?}")))?
        .dyn_into::<Promise>()
        .map_err(|_err| ShardError::Internal("getAlarm did not return Promise".to_owned()))?;
    let val = JsFuture::from(promise)
        .await
        .map_err(|err| ShardError::Internal(format!("getAlarm rejected: {err:?}")))?;
    if val.is_null() || val.is_undefined() {
        return Ok(None);
    }
    js_number_to_i64(&val).map(Some)
}

fn has_table(sql: &JsSql, table_name: &str) -> Result<bool, ShardError> {
    let rows = sql.exec(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ? LIMIT 1",
        &[SqlVal::String(table_name.to_owned())],
    )?;
    Ok(!rows.is_empty())
}

fn insert_tx(
    sql: &JsSql,
    key: &str,
    body: &[u8],
    metadata: Option<&str>,
    mode: WireWriteMode,
    expected_gen: Option<u64>,
    ttl_ms: Option<i64>,
) -> Result<InsertOutcome, ShardError> {
    let meta = ensure_meta_tx(sql)?;
    let rows = sql.exec(
        "SELECT generation FROM edgezero_rows WHERE key = ? LIMIT 1",
        &[SqlVal::String(key.to_owned())],
    )?;

    let existing_gen = match rows.into_iter().next() {
        None => None,
        Some(cols) => match cols.into_iter().next() {
            Some(SqlVal::String(raw_gen)) => Some(raw_gen.parse::<u64>().map_err(|_err| {
                ShardError::Internal("corrupt generation stored in edgezero_rows".to_owned())
            })?),
            _ => {
                return Err(ShardError::Internal(
                    "unexpected generation column type".to_owned(),
                ));
            }
        },
    };

    match mode {
        WireWriteMode::Add => {
            if existing_gen.is_some() {
                return Ok(InsertOutcome::PreconditionFailed);
            }
        }
        WireWriteMode::IfGenerationMatch => {
            if existing_gen != expected_gen {
                return Ok(InsertOutcome::PreconditionFailed);
            }
        }
        WireWriteMode::Overwrite => {}
    }

    let next_gen = meta
        .allocator
        .checked_add(1)
        .ok_or_else(|| ShardError::Internal("generation allocator exhausted".to_owned()))?;
    let next_gen_str = next_gen.to_string();

    sql.exec(
        "UPDATE edgezero_meta SET allocator = ? WHERE singleton = 1",
        &[SqlVal::String(next_gen_str.clone())],
    )?;

    let expires_at_ms = match ttl_ms {
        Some(ms) => Some(
            now_ms()
                .checked_add(ms)
                .ok_or_else(|| ShardError::BadRequest("expiry timestamp overflow".to_owned()))?,
        ),
        None => None,
    };

    sql.exec(
        "INSERT OR REPLACE INTO edgezero_rows (key, body, metadata, generation, expires_at_ms) VALUES (?, ?, ?, ?, ?)",
        &[
            SqlVal::String(key.to_owned()),
            SqlVal::Blob(body.to_vec()),
            metadata.map_or(SqlVal::Null, |text| SqlVal::String(text.to_owned())),
            SqlVal::String(next_gen_str),
            expires_at_ms.map_or(SqlVal::Null, SqlVal::Integer),
        ],
    )?;

    Ok(InsertOutcome::Written)
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Number::is_safe_integer validates finite integer within +-2^53 before i64 cast"
)]
fn js_number_to_i64(val: &JsValue) -> Result<i64, ShardError> {
    let Some(num) = val.as_f64() else {
        return Err(ShardError::Internal(
            "expected numeric JS value for integer column".to_owned(),
        ));
    };
    if !Number::is_safe_integer(val) {
        return Err(ShardError::Internal(
            "numeric JS value outside safe integer range".to_owned(),
        ));
    }
    Ok(num as i64)
}

fn js_to_sql_val(val: JsValue) -> Result<SqlVal, ShardError> {
    if val.is_null() || val.is_undefined() {
        return Ok(SqlVal::Null);
    }
    if let Some(text) = val.as_string() {
        return Ok(SqlVal::String(text));
    }
    if val.as_f64().is_some() {
        return js_number_to_i64(&val).map(SqlVal::Integer);
    }
    if let Ok(arr) = val.clone().dyn_into::<Uint8Array>() {
        let len = usize::try_from(arr.length())
            .map_err(|_err| ShardError::Internal("blob length overflow".to_owned()))?;
        let mut bytes = vec![0_u8; len];
        arr.copy_to(&mut bytes);
        return Ok(SqlVal::Blob(bytes));
    }
    if let Ok(buf) = val.dyn_into::<ArrayBuffer>() {
        let arr = Uint8Array::new(&buf);
        let len = usize::try_from(arr.length())
            .map_err(|_err| ShardError::Internal("blob length overflow".to_owned()))?;
        let mut bytes = vec![0_u8; len];
        arr.copy_to(&mut bytes);
        return Ok(SqlVal::Blob(bytes));
    }
    Err(ShardError::Internal(
        "unsupported SQLite column value type".to_owned(),
    ))
}

fn read_meta_if_present(sql: &JsSql) -> Result<Option<ShardMeta>, ShardError> {
    let meta_exists = has_table(sql, "edgezero_meta")?;
    let rows_exists = has_table(sql, "edgezero_rows")?;
    if !meta_exists {
        if rows_exists {
            return Err(ShardError::Internal(
                "edgezero_rows exists without edgezero_meta".to_owned(),
            ));
        }
        return Ok(None);
    }
    if !rows_exists {
        return Err(ShardError::Internal(
            "edgezero_meta exists without edgezero_rows".to_owned(),
        ));
    }
    let rows = sql.exec(
        "SELECT schema_version, instance, allocator FROM edgezero_meta WHERE singleton = 1",
        &[],
    )?;
    let Some(cols) = rows.into_iter().next() else {
        return Err(ShardError::Internal(
            "edgezero_meta singleton row missing".to_owned(),
        ));
    };
    let mut iter = cols.into_iter();
    let Some(SqlVal::Integer(schema_version)) = iter.next() else {
        return Err(ShardError::Internal(
            "corrupt schema_version in edgezero_meta".to_owned(),
        ));
    };
    if schema_version != SCHEMA_VERSION {
        return Err(ShardError::Internal(format!(
            "unsupported shard schema_version {schema_version}"
        )));
    }
    let instance = match iter.next() {
        Some(SqlVal::String(id)) if !id.is_empty() => id,
        _ => {
            return Err(ShardError::Internal(
                "corrupt instance in edgezero_meta".to_owned(),
            ));
        }
    };
    let allocator = match iter.next() {
        Some(SqlVal::String(raw)) => raw.parse::<u64>().map_err(|_err| {
            ShardError::Internal("corrupt allocator in edgezero_meta".to_owned())
        })?,
        _ => {
            return Err(ShardError::Internal(
                "corrupt allocator column type in edgezero_meta".to_owned(),
            ));
        }
    };
    Ok(Some(ShardMeta {
        allocator,
        instance,
    }))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "alarm epoch ms is well within 53-bit JS Number safe integer range"
)]
async fn set_alarm(storage_js: &JsValue, scheduled_ms: i64) -> Result<(), ShardError> {
    let set_fn = Reflect::get(storage_js, &JsValue::from_str("setAlarm"))
        .map_err(|err| ShardError::Internal(format!("lookup setAlarm failed: {err:?}")))?
        .dyn_into::<Function>()
        .map_err(|_err| ShardError::Internal("storage.setAlarm is not callable".to_owned()))?;
    let promise = set_fn
        .call1(storage_js, &JsValue::from_f64(scheduled_ms as f64))
        .map_err(|err| ShardError::Internal(format!("setAlarm call failed: {err:?}")))?
        .dyn_into::<Promise>()
        .map_err(|_err| ShardError::Internal("setAlarm did not return Promise".to_owned()))?;
    JsFuture::from(promise)
        .await
        .map_err(|err| ShardError::Internal(format!("setAlarm rejected: {err:?}")))?;
    Ok(())
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "SQLite integer parameters in cf-rows-v1 are small schema versions, limits, or epoch ms within +-2^53"
)]
fn sql_val_to_js(val: &SqlVal) -> Result<JsValue, ShardError> {
    match val {
        SqlVal::Null => Ok(JsValue::NULL),
        SqlVal::Integer(num) => Ok(JsValue::from_f64(*num as f64)),
        SqlVal::String(text) => Ok(JsValue::from_str(text)),
        SqlVal::Blob(bytes) => {
            let len = u32::try_from(bytes.len())
                .map_err(|_err| ShardError::BadRequest("blob exceeds u32 length".to_owned()))?;
            let arr = Uint8Array::new_with_length(len);
            arr.copy_from(bytes);
            Ok(arr.into())
        }
    }
}

fn sweep_expired_tx(sql: &JsSql) -> Result<Option<i64>, ShardError> {
    if read_meta_if_present(sql)?.is_none() {
        return Ok(None);
    }
    let now = now_ms();
    sql.exec(
        "DELETE FROM edgezero_rows WHERE key IN (
            SELECT key FROM edgezero_rows
            WHERE expires_at_ms IS NOT NULL AND expires_at_ms <= ?
            ORDER BY expires_at_ms ASC
            LIMIT ?
        )",
        &[SqlVal::Integer(now), SqlVal::Integer(SWEEP_BATCH_ROWS)],
    )?;
    min_expiry(sql)
}

fn min_expiry(sql: &JsSql) -> Result<Option<i64>, ShardError> {
    let rows = sql.exec(
        "SELECT MIN(expires_at_ms) FROM edgezero_rows WHERE expires_at_ms IS NOT NULL",
        &[],
    )?;
    let next_ms = match rows
        .into_iter()
        .next()
        .and_then(|cols| cols.into_iter().next())
    {
        Some(SqlVal::Integer(ts)) => Some(ts),
        Some(SqlVal::Null) | None => None,
        _ => {
            return Err(ShardError::Internal(
                "unexpected expires_at_ms column type".to_owned(),
            ));
        }
    };
    Ok(next_ms)
}

fn empty_response(status: u16) -> Result<Response, ShardError> {
    Response::empty()
        .map(|resp| resp.with_status(status))
        .map_err(|err| ShardError::Internal(format!("build empty response failed: {err}")))
}

fn json_response<T>(value: &T) -> Result<Response, ShardError>
where
    T: Serialize,
{
    let encoded = serde_json::to_string(value)
        .map_err(|err| ShardError::Internal(format!("serialize json response failed: {err}")))?;
    let headers = Headers::new();
    headers
        .set("content-type", "application/json")
        .map_err(|err| ShardError::Internal(format!("set content-type failed: {err}")))?;
    Response::ok(encoded)
        .map(|resp| resp.with_headers(headers))
        .map_err(|err| ShardError::Internal(format!("build json response failed: {err}")))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "Date::now() returns finite UTC epoch milliseconds well within i64 range"
)]
fn now_ms() -> i64 {
    let ms = js_sys::Date::now();
    if ms.is_finite() && ms >= 0.0 {
        ms.trunc() as i64
    } else {
        0
    }
}

async fn parse_json_body<T>(req: &mut Request) -> Result<T, ShardError>
where
    T: DeserializeOwned,
{
    let bytes = req
        .bytes()
        .await
        .map_err(|err| ShardError::BadRequest(format!("read request body failed: {err}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|_err| ShardError::BadRequest("malformed json request body".to_owned()))
}

fn random_instance_id() -> String {
    let global = js_sys::global();
    if let Ok(crypto) = Reflect::get(&global, &JsValue::from_str("crypto"))
        && let Ok(random_uuid) = Reflect::get(&crypto, &JsValue::from_str("randomUUID"))
        && let Ok(func) = random_uuid.dyn_into::<Function>()
        && let Ok(val) = func.call0(&crypto)
        && let Some(uuid) = val.as_string()
        && !uuid.is_empty()
    {
        return uuid;
    }
    let ts = now_ms();
    let r1 = Math::random().to_bits();
    let r2 = Math::random().to_bits();
    format!("ez-{ts:x}-{r1:016x}-{r2:016x}")
}

fn shard_error_message(err: &ShardError) -> String {
    match err {
        ShardError::BadRequest(msg) | ShardError::Internal(msg) | ShardError::RolledBack(msg) => {
            msg.clone()
        }
        ShardError::NotFound => "not found".to_owned(),
        ShardError::PreconditionFailed => "precondition failed".to_owned(),
    }
}

fn validate_key(key: &str) -> Result<(), ShardError> {
    if key.is_empty() || key.len() > 512 {
        return Err(ShardError::BadRequest(
            "key must be 1..=512 bytes".to_owned(),
        ));
    }
    Ok(())
}
