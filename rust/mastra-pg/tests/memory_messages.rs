//! Replays message scenarios captured from the real `@mastra/pg` PostgresStore and compares
//! every return value, error message and resulting table row (timestamps of `now()` normalized).

use std::collections::HashSet;
use std::sync::LazyLock;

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
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

const OPS: &str = include_str!("fixtures/memory_messages_ops.json");
const EXPECTED: &str = include_str!("fixtures/memory_messages_out.json");
const DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");
const RESET: &str = "DROP TABLE IF EXISTS public.mastra_threads, public.mastra_messages, \
    public.mastra_memory_run_fences, public.memory_messages_3 CASCADE";
const TS: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'"#;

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
    let expected: Vec<Value> = serde_json::from_str(EXPECTED)?;
    assert_eq!(ops.len(), expected.len(), "fixture step counts differ");
    for (op, want) in ops.iter().zip(&expected) {
        let step = want["step"].clone();
        let got = run_step(&pool, op).await?;
        assert_step(&step, &got, want);
        let rows = dump_rows(&pool).await?;
        assert_eq!(
            canonical_rows(normalize(rows)),
            canonical_rows(normalize(want["rows"].clone())),
            "rows after step {step}"
        );
    }
    Ok(())
}

/// Runs one fixture op. The outer error is harness failure; the inner one is the store's outcome.
async fn run_step(pool: &PgPool, op: &Value) -> Result<Result<Value, String>, sqlx::Error> {
    let args = &op["args"];
    let outcome = match op["op"].as_str().unwrap_or_default() {
        "sql" => {
            sqlx::raw_sql(op["sql"].as_str().unwrap_or_default())
                .execute(pool)
                .await?;
            return Ok(Ok(Value::Null));
        }
        "saveThread" => save_thread_op(pool, args).await,
        "getThreadById" => get_thread_op(pool, args).await,
        "saveMessages" => save_op(pool, args).await,
        "listMessages" => list_op(pool, args).await,
        "updateMessages" => update_op(pool, args).await,
        "deleteMessages" => delete_op(pool, args).await.map(|()| Value::Null),
        other => return Err(sqlx::Error::Protocol(format!("unknown fixture op {other}"))),
    };
    // node-pg reports the server message itself, without sqlx's `error returned from database:`.
    Ok(outcome.map_err(|e| match &e {
        MemoryThreadError::Database(sqlx::Error::Database(db)) => db.message().to_owned(),
        _ => e.to_string(),
    }))
}

async fn save_thread_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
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

async fn get_thread_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
    let found = get_thread_by_id(pool, str_arg(args, "threadId"), None).await?;
    Ok(found.map_or(Value::Null, |t| thread_json(&t, false)))
}

async fn save_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
    let items = args["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let messages: Vec<NewMessage<'_>> = items.iter().map(new_message).collect();
    let saved = save_messages(pool, &messages, fence_arg(args, "fence")).await?;
    Ok(json!({ "messages": saved.iter().map(saved_json).collect::<Vec<_>>() }))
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

async fn list_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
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

fn page_json(page: &MemoryMessagePage) -> Value {
    let per_page = match page.per_page {
        PerPage::All => Value::Bool(false),
        PerPage::Count(n) => json!(n),
    };
    json!({
        "messages": page.messages.iter().map(list_message_json).collect::<Vec<_>>(),
        "total": page.total,
        "page": page.page,
        "perPage": per_page,
        "hasMore": page.has_more,
    })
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

async fn update_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
    let items = args["messages"].as_array().map_or(&[][..], Vec::as_slice);
    let updates: Vec<MessageUpdate<'_>> = items.iter().map(update_arg).collect();
    let rows = update_messages(pool, &updates, fence_arg(args, "fence")).await?;
    Ok(Value::Array(rows.iter().map(row_json).collect()))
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
fn thread_json(thread: &MemoryThread, omit_null_metadata: bool) -> Value {
    let mut out = json!({
        "id": thread.id,
        "resourceId": thread.resource_id,
        "title": thread.title,
        "createdAt": thread.created_at,
        "updatedAt": thread.updated_at,
    });
    match &thread.metadata {
        Some(metadata) => out["metadata"] = metadata.clone(),
        None if !omit_null_metadata => out["metadata"] = Value::Null,
        None => {}
    }
    out
}

fn saved_json(saved: &SavedMessage) -> Value {
    let mut out = json!({
        "id": saved.id,
        "threadId": saved.thread_id,
        "resourceId": saved.resource_id,
        "role": saved.role,
        "createdAt": saved.created_at,
        "content": saved.content,
    });
    if let Some(msg_type) = &saved.msg_type {
        out["type"] = json!(msg_type);
    }
    out
}

/// Listing omits the type when absent (string content) or the default `v2`; others are reported.
fn list_message_json(m: &MemoryMessage) -> Value {
    let mut out = row_json(m);
    if matches!(m.msg_type.as_deref(), None | Some("v2")) {
        out.as_object_mut().map(|o| o.remove("type"));
    }
    out
}

fn row_json(m: &MemoryMessage) -> Value {
    json!({
        "id": m.id,
        "threadId": m.thread_id,
        "resourceId": m.resource_id,
        "role": m.role,
        "type": m.msg_type,
        "createdAt": m.created_at,
        "content": m.content,
    })
}

fn assert_step(step: &Value, got: &Result<Value, String>, want: &Value) {
    let actual = match got {
        Ok(result) => json!({ "result": result }),
        Err(message) => json!({ "error": message }),
    };
    let expected = match want.get("error").filter(|e| !e.is_null()) {
        Some(error) => json!({ "error": error["message"] }),
        None => json!({ "result": want.get("result").cloned().unwrap_or(Value::Null) }),
    };
    assert_eq!(
        normalize(actual),
        normalize(expected),
        "return or error after step {step}"
    );
}

/// Rows of every table the scenarios touch, shaped like the capture driver's dump.
async fn dump_rows(pool: &PgPool) -> Result<Value, sqlx::Error> {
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
    Ok(json!({
        "threads": json_rows(pool, &threads).await?,
        "messages": json_rows(pool, &messages).await?,
        "fences": json_rows(pool, fences).await?,
        "vector": vector,
    }))
}
/// The capture found no `memory_messages_3` table, so its dump is `null`.
async fn vector_rows(pool: &PgPool) -> Result<Value, sqlx::Error> {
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
        None => Ok(Value::Null),
    }
}

async fn json_rows(pool: &PgPool, select: &str) -> Result<Value, sqlx::Error> {
    let sql = format!("SELECT COALESCE(json_agg(t), '[]'::json) FROM ({select}) t");
    sqlx::query_scalar::<_, Value>(&sql).fetch_one(pool).await
}

/// Row order is unspecified in SQL; sort each table's rows by their canonical text.
fn canonical_rows(tables: Value) -> Value {
    let Value::Object(map) = tables else {
        return tables;
    };
    Value::Object(
        map.into_iter()
            .map(|(name, rows)| {
                let mut items = match rows {
                    Value::Array(items) => items,
                    other => return (name, other),
                };
                items.sort_by_key(|row| row.to_string());
                (name, Value::Array(items))
            })
            .collect(),
    )
}

/// Replaces `now()` timestamps with a marker on both sides. A timestamp is `now()`-derived only
/// when the fixture never supplies it, so every fixed timestamp must match exactly.
fn normalize(value: Value) -> Value {
    match value {
        Value::String(s) if is_timestamp(&s) && !FIXED_TIMESTAMPS.contains(&s) => {
            Value::String("<now>".to_owned())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, item)| (key, normalize(item)))
                .collect(),
        ),
        other => other,
    }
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
