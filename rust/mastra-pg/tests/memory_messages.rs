//! Replays message scenarios captured from the real `@mastra/pg` PostgresStore and compares
//! every return value, error message and resulting table row (timestamps of `now()` normalized).
//! Results and expectations are JS value trees, so lone surrogates from astral characters survive.

use std::collections::HashSet;
use std::sync::LazyLock;

use indexmap::IndexMap;
use mastra_pg::js_json::parse_js;
use mastra_pg::js_value::{JsValue, js_str, js_stringify, js_text};
use mastra_pg::memory_message_include::IncludeSpec;
use mastra_pg::memory_message_list::{MemoryMessagePage, MessageListArgs, list_messages};
use mastra_pg::memory_message_query::DateRange;
use mastra_pg::memory_message_save::{NewMessage, SavedMessage, save_messages};
use mastra_pg::memory_message_write::{MessageUpdate, delete_messages, update_messages};
use mastra_pg::memory_messages::MemoryMessage;
use mastra_pg::memory_threads::{
    MemoryThread, MemoryThreadError, NewMemoryThread, get_thread_by_id, save_thread,
};
use mastra_pg::workflow_summary_list::PerPage;
use mastra_pg::workflow_write_fence::RunWriteFence;
use serde_json::{Number, Value};
use sqlx::{PgPool, postgres::PgPoolOptions};

const OPS: &str = include_str!("fixtures/memory_messages_ops.json");
const EXPECTED: &str = include_str!("fixtures/memory_messages_out.json");
const DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");
const RESET: &str = "DROP TABLE IF EXISTS public.mastra_threads, public.mastra_messages, \
    public.mastra_memory_run_fences, public.memory_messages_3 CASCADE";
const TS: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'"#;

/// Converts a Rust value to its JS form for `js_obj!`.
trait IntoJs {
    fn into_js(self) -> JsValue;
}

impl IntoJs for JsValue {
    fn into_js(self) -> JsValue {
        self
    }
}

impl IntoJs for &str {
    fn into_js(self) -> JsValue {
        JsValue::string(self)
    }
}

impl IntoJs for String {
    fn into_js(self) -> JsValue {
        JsValue::string(&self)
    }
}

impl IntoJs for i64 {
    fn into_js(self) -> JsValue {
        JsValue::Number(Number::from(self))
    }
}

impl IntoJs for bool {
    fn into_js(self) -> JsValue {
        JsValue::Bool(self)
    }
}

impl<T: IntoJs> IntoJs for Option<T> {
    fn into_js(self) -> JsValue {
        self.map_or(JsValue::Null, IntoJs::into_js)
    }
}

/// Builds a JS object from `"key" => value` pairs, in order.
macro_rules! js_obj {
    ($($key:literal => $value:expr),* $(,)?) => {
        obj(vec![$(($key, IntoJs::into_js($value))),*])
    };
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn message_operations_match_mastra_pg_returns_and_rows()
-> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database; the replay drops tables"
    );
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await?;
    sqlx::raw_sql(RESET).execute(&pool).await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    let ops: Vec<Value> = serde_json::from_str(OPS)?;
    let JsValue::Array(expected) = parse_js(EXPECTED).ok_or("expected fixture is not JSON")? else {
        return Err("expected fixture is not an array".into());
    };
    assert_eq!(ops.len(), expected.len(), "fixture step counts differ");
    for (op, want) in ops.iter().zip(&expected) {
        let step = js_stringify(&field(want, "step"));
        let got = run_step(&pool, op).await?;
        assert_step(&step, &got, want);
        let rows = dump_rows(&pool).await?;
        assert_eq!(
            js_stringify(&canonical_rows(normalize(rows))),
            js_stringify(&canonical_rows(normalize(field(want, "rows")))),
            "rows after step {step}"
        );
    }
    Ok(())
}

/// Runs one fixture op. The outer error is harness failure; the inner one is the store's outcome.
async fn run_step(pool: &PgPool, op: &Value) -> Result<Result<JsValue, String>, sqlx::Error> {
    let args = &op["args"];
    let outcome = match op["op"].as_str().unwrap_or_default() {
        "sql" => {
            sqlx::raw_sql(op["sql"].as_str().unwrap_or_default())
                .execute(pool)
                .await?;
            return Ok(Ok(JsValue::Null));
        }
        "saveThread" => save_thread_op(pool, args).await,
        "getThreadById" => get_thread_op(pool, args).await,
        "saveMessages" => save_op(pool, args).await,
        "listMessages" => list_op(pool, args).await,
        "updateMessages" => update_op(pool, args).await,
        "deleteMessages" => delete_op(pool, args).await.map(|()| JsValue::Null),
        other => return Err(sqlx::Error::Protocol(format!("unknown fixture op {other}"))),
    };
    // node-pg reports the server message itself, without sqlx's `error returned from database:`.
    Ok(outcome.map_err(|e| match &e {
        MemoryThreadError::Database(sqlx::Error::Database(db)) => db.message().to_owned(),
        _ => e.to_string(),
    }))
}

async fn save_thread_op(pool: &PgPool, args: &Value) -> Result<JsValue, MemoryThreadError> {
    let thread = &args["thread"];
    let new_thread = NewMemoryThread {
        id: str_arg(thread, "id"),
        resource_id: str_arg(thread, "resourceId"),
        title: str_arg(thread, "title"),
        metadata: non_null(thread.get("metadata")),
        created_at: str_arg(thread, "createdAt"),
        updated_at: str_arg(thread, "updatedAt"),
    };
    let saved = save_thread(pool, new_thread, None).await?;
    Ok(thread_json(&saved, true))
}

async fn get_thread_op(pool: &PgPool, args: &Value) -> Result<JsValue, MemoryThreadError> {
    let found = get_thread_by_id(pool, str_arg(args, "threadId"), None).await?;
    Ok(found.map_or(JsValue::Null, |t| thread_json(&t, false)))
}

async fn save_op(pool: &PgPool, args: &Value) -> Result<JsValue, MemoryThreadError> {
    let items = args["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let messages: Vec<NewMessage<'_>> = items.iter().map(new_message).collect();
    let saved = save_messages(pool, &messages, fence_arg(args, "fence")).await?;
    Ok(js_obj! {
        "messages" => JsValue::Array(saved.iter().map(saved_json).collect()),
    })
}

fn new_message(m: &Value) -> NewMessage<'_> {
    NewMessage {
        id: str_arg(m, "id"),
        thread_id: m["threadId"].as_str(),
        resource_id: m["resourceId"].as_str(),
        role: str_arg(m, "role"),
        content: &m["content"],
        created_at: str_arg(m, "createdAt"),
        msg_type: m["type"].as_str(),
    }
}

async fn list_op(pool: &PgPool, args: &Value) -> Result<JsValue, MemoryThreadError> {
    let thread_ids = thread_ids_arg(&args["threadId"]);
    let filter = &args["filter"];
    let include = include_args(args);
    let list_args = MessageListArgs {
        thread_ids: &thread_ids,
        resource_id: args["resourceId"].as_str(),
        date_range: date_range_arg(&filter["dateRange"]),
        metadata: filter["metadata"].as_object(),
        page: args["page"].as_i64().unwrap_or_default(),
        per_page: per_page_arg(args.get("perPage")).unwrap_or(PerPage::Count(40)),
        desc: args["orderBy"]["direction"].as_str() == Some("DESC"),
        include_total: args["includeTotal"].as_bool().unwrap_or(true),
        include: &include,
    };
    let page = list_messages(pool, &list_args).await?;
    Ok(page_json(&page))
}

fn page_json(page: &MemoryMessagePage) -> JsValue {
    let per_page = match page.per_page {
        PerPage::All => JsValue::Bool(false),
        PerPage::Count(n) => IntoJs::into_js(n),
    };
    js_obj! {
        "messages" => JsValue::Array(page.messages.iter().map(list_message_json).collect()),
        "total" => page.total,
        "page" => page.page,
        "perPage" => per_page,
        "hasMore" => page.has_more,
    }
}

fn thread_ids_arg(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().unwrap_or_default().to_owned())
            .collect(),
        other => vec![other.as_str().unwrap_or_default().to_owned()],
    }
}

fn include_args(args: &Value) -> Vec<IncludeSpec<'_>> {
    args["include"].as_array().map_or_else(Vec::new, |items| {
        items
            .iter()
            .map(|spec| IncludeSpec {
                id: str_arg(spec, "id"),
                with_previous: spec["withPreviousMessages"].as_i64().unwrap_or_default(),
                with_next: spec["withNextMessages"].as_i64().unwrap_or_default(),
            })
            .collect()
    })
}

fn date_range_arg(range: &Value) -> Option<DateRange<'_>> {
    let range = non_null(Some(range))?;
    Some(DateRange {
        start: range["start"].as_str(),
        start_exclusive: range["startExclusive"].as_bool().unwrap_or(false),
        end: range["end"].as_str(),
        end_exclusive: range["endExclusive"].as_bool().unwrap_or(false),
    })
}

async fn update_op(pool: &PgPool, args: &Value) -> Result<JsValue, MemoryThreadError> {
    let items = args["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let updates: Vec<MessageUpdate<'_>> = items.iter().map(update_arg).collect();
    let rows = update_messages(pool, &updates, fence_arg(args, "fence")).await?;
    Ok(JsValue::Array(rows.iter().map(row_json).collect()))
}

fn update_arg(m: &Value) -> MessageUpdate<'_> {
    MessageUpdate {
        id: str_arg(m, "id"),
        thread_id: m["threadId"].as_str(),
        resource_id: m["resourceId"].as_str(),
        role: m["role"].as_str(),
        content: m.get("content"),
    }
}

async fn delete_op(pool: &PgPool, args: &Value) -> Result<(), MemoryThreadError> {
    let ids: Vec<&str> = args["messageIds"].as_array().map_or_else(Vec::new, |ids| {
        ids.iter().map(|v| v.as_str().unwrap_or_default()).collect()
    });
    delete_messages(pool, &ids, fence_arg(&args["options"], "fence")).await
}

fn per_page_arg(value: Option<&Value>) -> Option<PerPage> {
    match value {
        None => None,
        Some(Value::Bool(false)) => Some(PerPage::All),
        Some(v) => Some(PerPage::Count(v.as_i64().unwrap_or_default())),
    }
}

fn fence_arg<'a>(args: &'a Value, key: &str) -> Option<RunWriteFence<'a>> {
    let fence = non_null(args.get(key))?;
    Some(RunWriteFence {
        run_id: str_arg(fence, "runId"),
        generation: fence["generation"].as_i64().unwrap_or_default(),
        owner_id: str_arg(fence, "ownerId"),
    })
}

fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

fn str_arg<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// `saveThread` omits `metadata` when it is null; every other reader includes it.
fn thread_json(thread: &MemoryThread, omit_null_metadata: bool) -> JsValue {
    let mut out = js_obj! {
        "id" => thread.id.clone(),
        "resourceId" => thread.resource_id.clone(),
        "title" => thread.title.clone(),
        "createdAt" => thread.created_at.clone(),
        "updatedAt" => thread.updated_at.clone(),
    };
    match &thread.metadata {
        Some(metadata) => set_key(&mut out, "metadata", JsValue::from(metadata)),
        None if !omit_null_metadata => set_key(&mut out, "metadata", JsValue::Null),
        None => {}
    }
    out
}

fn saved_json(saved: &SavedMessage) -> JsValue {
    let mut out = js_obj! {
        "id" => saved.id.clone(),
        "threadId" => saved.thread_id.clone(),
        "resourceId" => saved.resource_id.clone(),
        "role" => saved.role.clone(),
        "createdAt" => saved.created_at.clone(),
        "content" => saved.content.clone(),
    };
    if let Some(msg_type) = &saved.msg_type {
        set_key(&mut out, "type", IntoJs::into_js(msg_type.clone()));
    }
    out
}

/// Listing omits the type when absent (string content) or the default `v2`; others are reported.
fn list_message_json(m: &MemoryMessage) -> JsValue {
    let mut out = row_json(m);
    if matches!(m.msg_type.as_deref(), None | Some("v2")) {
        remove_key(&mut out, "type");
    }
    out
}

fn row_json(m: &MemoryMessage) -> JsValue {
    js_obj! {
        "id" => m.id.clone(),
        "threadId" => m.thread_id.clone(),
        "resourceId" => m.resource_id.clone(),
        "role" => m.role.clone(),
        "type" => m.msg_type.clone(),
        "createdAt" => m.created_at.clone(),
        "content" => m.content.clone(),
    }
}

fn assert_step(step: &str, got: &Result<JsValue, String>, want: &JsValue) {
    let actual = match got {
        Ok(result) => js_obj! { "result" => result.clone() },
        Err(message) => js_obj! { "error" => message.clone() },
    };
    let expected = match field(want, "error") {
        JsValue::Null => js_obj! { "result" => field(want, "result") },
        error => js_obj! { "error" => field(&error, "message") },
    };
    assert_eq!(
        js_stringify(&normalize(actual)),
        js_stringify(&normalize(expected)),
        "return or error after step {step}"
    );
}

/// Rows of every table the scenarios touch, shaped like the capture driver's dump.
async fn dump_rows(pool: &PgPool) -> Result<JsValue, sqlx::Error> {
    let threads = format!(
        r#"SELECT id, "resourceId", title, metadata::text AS metadata,
               to_char("createdAt", {TS}) AS "createdAt",
               to_char("createdAtZ" AT TIME ZONE 'UTC', {TS}) AS "createdAtZ",
               to_char("updatedAt", {TS}) AS "updatedAt",
               to_char("updatedAtZ" AT TIME ZONE 'UTC', {TS}) AS "updatedAtZ"
           FROM public.mastra_threads"#
    );
    let messages = format!(
        r#"SELECT id, thread_id, content, role, type, "resourceId",
               to_char("createdAt", {TS}) AS "createdAt",
               to_char("createdAtZ" AT TIME ZONE 'UTC', {TS}) AS "createdAtZ"
           FROM public.mastra_messages"#
    );
    let fences = r#"SELECT "runId", generation::text AS generation, "ownerId",
           "retiredAt"::text AS "retiredAt" FROM public.mastra_memory_run_fences"#;
    let vector = vector_rows(pool).await?;
    Ok(js_obj! {
        "threads" => json_rows(pool, &threads).await?,
        "messages" => json_rows(pool, &messages).await?,
        "fences" => json_rows(pool, fences).await?,
        "vector" => vector,
    })
}

/// The capture found no `memory_messages_3` table, so its dump is `null`.
async fn vector_rows(pool: &PgPool) -> Result<JsValue, sqlx::Error> {
    let exists: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('public.memory_messages_3')::text")
            .fetch_one(pool)
            .await?;
    match exists {
        Some(_) => {
            json_rows(
                pool,
                "SELECT id, metadata::text AS metadata FROM public.memory_messages_3",
            )
            .await
        }
        None => Ok(JsValue::Null),
    }
}

async fn json_rows(pool: &PgPool, select: &str) -> Result<JsValue, sqlx::Error> {
    let sql = format!("SELECT COALESCE(json_agg(t), '[]'::json) FROM ({select}) t");
    let rows: Value = sqlx::query_scalar(&sql).fetch_one(pool).await?;
    Ok(JsValue::from(&rows))
}

/// Row order is unspecified in SQL; sort each table's rows by their canonical text.
fn canonical_rows(tables: JsValue) -> JsValue {
    let JsValue::Object(map) = tables else {
        return tables;
    };
    JsValue::Object(
        map.into_iter()
            .map(|(name, rows)| {
                let rows = match rows {
                    JsValue::Array(mut items) => {
                        items.sort_by_key(js_stringify);
                        JsValue::Array(items)
                    }
                    other => other,
                };
                (name, rows)
            })
            .collect(),
    )
}

/// Replaces `now()` timestamps with a marker on both sides, and sorts object keys: the harness
/// compares objects order-insensitively, as serde's map equality did. A timestamp is `now()`-derived
/// only when the fixture never supplies it, so every fixed timestamp must match exactly.
fn normalize(value: JsValue) -> JsValue {
    match value {
        JsValue::Str(units)
            if is_timestamp_units(&units) && !FIXED_TIMESTAMPS.contains(&js_text(&units)) =>
        {
            JsValue::string("<now>")
        }
        JsValue::Array(items) => JsValue::Array(items.into_iter().map(normalize).collect()),
        JsValue::Object(map) => {
            let mut entries: Vec<_> = map
                .into_iter()
                .map(|(key, item)| (key, normalize(item)))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            JsValue::Object(entries.into_iter().collect())
        }
        other => other,
    }
}

fn is_timestamp_units(units: &[u16]) -> bool {
    units.len() == 24 && is_timestamp(&js_text(units))
}

/// Every timestamp string the ops fixture supplies, as JS wrote it.
static FIXED_TIMESTAMPS: LazyLock<HashSet<String>> = LazyLock::new(|| {
    let mut set = HashSet::new();
    let ops: Value = serde_json::from_str(OPS).unwrap_or(Value::Null);
    collect_timestamps(&ops, &mut set);
    set
});

fn collect_timestamps(value: &Value, set: &mut HashSet<String>) {
    match value {
        Value::String(s) if is_timestamp(s) => {
            set.insert(s.clone());
        }
        Value::Array(items) => items.iter().for_each(|v| collect_timestamps(v, set)),
        Value::Object(map) => map.values().for_each(|v| collect_timestamps(v, set)),
        _ => {}
    }
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`, the form both JS and the `TS` column format produce.
fn is_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 24
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'.',
            23 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
}

/// A fixture's value under `key`; missing keys read as `null`, as the capture did.
fn field(value: &JsValue, key: &str) -> JsValue {
    value.get(key).cloned().unwrap_or_default()
}

fn obj(pairs: Vec<(&str, JsValue)>) -> JsValue {
    JsValue::Object(
        pairs
            .into_iter()
            .map(|(key, value)| (js_str(key), value))
            .collect::<IndexMap<_, _>>(),
    )
}

fn set_key(out: &mut JsValue, key: &str, value: JsValue) {
    if let JsValue::Object(map) = out {
        map.insert(js_str(key), value);
    }
}

fn remove_key(out: &mut JsValue, key: &str) {
    if let JsValue::Object(map) = out {
        map.shift_remove(&js_str(key));
    }
}
