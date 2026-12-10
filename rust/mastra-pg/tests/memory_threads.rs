//! Replays thread scenarios captured from the real `@mastra/pg` PostgresStore and compares
//! every return value, error message and resulting table row (timestamps of `now()` normalized).

use mastra_pg::memory_thread_list::{
    SortDirection, ThreadFilter, ThreadListArgs, ThreadOrder, ThreadOrderField, list_threads,
};
use mastra_pg::memory_threads::{
    MemoryThread, MemoryThreadError, NewMemoryThread, delete_thread, get_thread_by_id,
    get_thread_setting, save_thread, update_thread,
};
use mastra_pg::workflow_summary_list::PerPage;
use mastra_pg::workflow_write_fence::RunWriteFence;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

const OPS: &str = include_str!("fixtures/memory_threads_ops.json");
const EXPECTED: &str = include_str!("fixtures/memory_threads_out.json");
const DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");
const SETTINGS: &str = include_str!("fixtures/thread-settings-pg.jsonl");
const RESET: &str = "DROP TABLE IF EXISTS public.mastra_threads, public.mastra_messages, \
    public.mastra_memory_run_fences, public.memory_messages_3 CASCADE";
const TS: &str = r#"'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'"#;
/// Timestamps at or after this date are `now()` values from the capture run.
const NOW_CUTOFF: &str = "2026-04-01";

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn thread_operations_match_mastra_pg_returns_and_rows()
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
    assert_thread_settings(&pool).await?;
    Ok(())
}

async fn assert_thread_settings(pool: &PgPool) -> Result<(), Box<dyn std::error::Error>> {
    sqlx::query(
        r#"INSERT INTO public.mastra_threads
           (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ('thread-1', 'r1', 't', $1, '2024-01-01', '2024-01-01'),
                  ('thread-empty', 'r2', 'empty', NULL, '2024-01-01', '2024-01-01')"#,
    )
    .bind(json!({
        "nested": {"a": 1},
        "nothing": null,
        "factoryOpenRuns": [{"kickoffId": "k1"}],
    }))
    .execute(pool)
    .await?;
    let mut records = SETTINGS.lines().map(serde_json::from_str::<Value>);
    let settings = records.next().ok_or("missing settings capture")??;
    let calls = settings["calls"]
        .as_array()
        .ok_or("missing settings calls")?;
    assert_eq!(calls.len(), 6);
    for call in calls {
        let args = &call["args"];
        let thread = args["threadId"].as_str().ok_or("missing thread id")?;
        let key = args["key"].as_str().ok_or("missing setting key")?;
        let value = get_thread_setting(pool, thread, key).await?;
        assert_eq!(value.as_ref(), call.get("result"), "{thread}/{key}");
    }
    let rows = records.next().ok_or("missing settings rows capture")??;
    let actual = json_rows(
        pool,
        r#"SELECT id, "resourceId", title, metadata FROM public.mastra_threads
           WHERE id IN ('thread-1', 'thread-empty') ORDER BY id"#,
    )
    .await?;
    assert_eq!(actual, rows["calls"][0]["result"]);
    assert!(records.next().is_none());

    sqlx::query(
        r#"INSERT INTO public.mastra_threads
           (id, "resourceId", title, metadata, "createdAt", "updatedAt")
           VALUES ('setting-object', 'r1', 'object', $1, '2024-01-01', '2024-01-01'),
                  ('setting-array', 'r1', 'array', $2, '2024-01-01', '2024-01-01'),
                  ('setting-scalar', 'r1', 'scalar', $3, '2024-01-01', '2024-01-01'),
                  ('setting-json-null', 'r1', 'null', $4, '2024-01-01', '2024-01-01')"#,
    )
    .bind(json!({"": false, "0": "zero", "nested.key": [42]}))
    .bind(json!(["zero"]))
    .bind(json!("zero"))
    .bind(Value::Null)
    .execute(pool)
    .await?;
    for (id, key, expected) in [
        ("setting-object", "", Some(json!(false))),
        ("setting-object", "0", Some(json!("zero"))),
        ("setting-object", "nested.key", Some(json!([42]))),
        ("setting-array", "0", None),
        ("setting-scalar", "0", None),
        ("setting-json-null", "0", None),
    ] {
        assert_eq!(
            get_thread_setting(pool, id, key).await?,
            expected,
            "{id}/{key}"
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
        "saveThread" => save_op(pool, args).await.map(|t| thread_json(&t, true)),
        "getThreadById" => get_op(pool, args).await,
        "listThreads" => list_op(pool, args).await,
        "updateThread" => update_op(pool, args).await,
        "deleteThread" => delete_thread(pool, str_arg(args, "threadId"))
            .await
            .map(|()| Value::Null),
        other => return Err(sqlx::Error::Protocol(format!("unknown fixture op {other}"))),
    };
    Ok(outcome.map_err(|e| e.to_string()))
}

async fn save_op(pool: &PgPool, args: &Value) -> Result<MemoryThread, MemoryThreadError> {
    let thread = &args["thread"];
    let new_thread = NewMemoryThread {
        id: str_arg(thread, "id"),
        resource_id: str_arg(thread, "resourceId"),
        title: str_arg(thread, "title"),
        metadata: non_null(thread.get("metadata")),
        created_at: str_arg(thread, "createdAt"),
        updated_at: str_arg(thread, "updatedAt"),
    };
    save_thread(pool, new_thread, fence_arg(args)).await
}

async fn get_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
    let found =
        get_thread_by_id(pool, str_arg(args, "threadId"), args["resourceId"].as_str()).await?;
    Ok(found.map_or(Value::Null, |t| thread_json(&t, false)))
}

async fn update_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
    let updated = update_thread(
        pool,
        str_arg(args, "id"),
        args["title"].as_str(),
        non_null(args.get("metadata")),
        fence_arg(args),
    )
    .await?;
    Ok(thread_json(&updated, false))
}

async fn list_op(pool: &PgPool, args: &Value) -> Result<Value, MemoryThreadError> {
    let filter = &args["filter"];
    let order_by = &args["orderBy"];
    let list_args = ThreadListArgs {
        page: args["page"].as_i64().unwrap_or_default(),
        per_page: per_page_arg(args.get("perPage")),
        order_by: ThreadOrder {
            field: match order_by["field"].as_str() {
                Some("updatedAt") => ThreadOrderField::UpdatedAt,
                _ => ThreadOrderField::CreatedAt,
            },
            direction: match order_by["direction"].as_str() {
                Some("ASC") => SortDirection::Asc,
                _ => SortDirection::Desc,
            },
        },
        filter: ThreadFilter {
            resource_id: filter["resourceId"].as_str(),
            metadata: filter["metadata"].as_object(),
        },
    };
    let page = list_threads(pool, list_args).await?;
    let per_page = match page.per_page {
        PerPage::All => Value::Bool(false),
        PerPage::Count(n) => json!(n),
    };
    Ok(json!({
        "threads": page.threads.iter().map(|t| thread_json(t, false)).collect::<Vec<_>>(),
        "total": page.total,
        "page": page.page,
        "perPage": per_page,
        "hasMore": page.has_more,
    }))
}

fn per_page_arg(value: Option<&Value>) -> Option<PerPage> {
    match value {
        None => None,
        Some(Value::Bool(false)) => Some(PerPage::All),
        Some(v) => Some(PerPage::Count(v.as_i64().unwrap_or_default())),
    }
}

fn fence_arg(args: &Value) -> Option<RunWriteFence<'_>> {
    let fence = non_null(args.get("fence"))?;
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
    let vector = "SELECT id, metadata::text AS metadata FROM public.memory_messages_3";
    Ok(json!({
        "threads": json_rows(pool, &threads).await?,
        "messages": json_rows(pool, &messages).await?,
        "fences": json_rows(pool, fences).await?,
        "vector": json_rows(pool, vector).await?,
    }))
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

/// Replaces timestamps of `now()` (after the capture date) with a marker on both sides.
fn normalize(value: Value) -> Value {
    match value {
        Value::String(s) if is_now(&s) => Value::String("<now>".to_owned()),
        Value::Array(items) => Value::Array(items.into_iter().map(normalize).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, item)| (key, normalize(item)))
                .collect(),
        ),
        other => other,
    }
}

fn is_now(s: &str) -> bool {
    s.get(..10)
        .is_some_and(|date| date.as_bytes()[4] == b'-' && date >= NOW_CUTOFF)
}
