//! End-to-end storage-adapter tests for the boundary behavior the scoped PG
//! tests do not already assert: row parse/validate (RFC3339, roles, foreign
//! bounds, fail-before-write), the owned Handle + blocking lane, the load
//! projection feeding `chat_history`, fixture ground truth, error
//! translation, and fence pass-through.

use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use factory_turn::FactoryError;
use factory_turn::controller_turn::RowSink;
use factory_turn::thread_history::{ThreadHistory, chat_history};
use factory_turn_pg::scope::{RunFence, TurnStoreScope};
use factory_turn_pg::sink::PgTurnRowSink;
use factory_turn_pg::{load_thread_history, parse_turn_rows, stored_row};
use mastra_pg::controller_turn_messages::TurnScope;
use mastra_pg::js_value::{JsValue, js_stringify};
use mastra_pg::memory_messages::MemoryMessage;
use mastra_pg::memory_threads::{save_thread, NewMemoryThread};
use serde_json::{Value, json};
use sqlx::{
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql, PgPool,
};
use tokio::runtime::Handle;

const DDL: &str = include_str!("../../mastra-pg/tests/fixtures/memory_threads_ddl.sql");
const CAPTURE: &str = include_str!("../../parity/factory-live-controller-http-original.json");

const THREAD_ID: &str = "live-http-thread";
const RESOURCE_ID: &str = "local";
const SIGNAL_ID: &str = "10b31b9d-fc82-49c6-ab9a-215ba56bc22c";
const ASSISTANT_ID: &str = "1e84430a-56c0-4551-ac4a-0e4e34d1754f";
const THREAD_BASELINE: &str = "2026-12-08T00:00:00.000Z";
const SIGNAL_AT: &str = "2026-12-09T07:53:12.336Z";
const ASSISTANT_AT: &str = "2026-12-09T07:53:12.412Z";
const SCOPE: TurnScope<'static> = TurnScope {
    thread_id: THREAD_ID,
    resource_id: RESOURCE_ID,
};

static DB_SEQ: AtomicUsize = AtomicUsize::new(0);

fn admin_url() -> Result<String, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable local PostgreSQL lab"
    );
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    assert!(
        host == "127.0.0.1" || host == "localhost",
        "SCARLETT_PG_TEST_URL must be a local disposable lab, got {url}"
    );
    Ok(url)
}

async fn fresh_pool() -> Result<PgPool, Box<dyn Error>> {
    let url = admin_url()?;
    let (base, _) = url
        .rsplit_once('/')
        .ok_or("SCARLETT_PG_TEST_URL must be a postgres URL")?;
    let database = format!(
        "adapter_turn_{}_{}",
        std::process::id(),
        DB_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPoolOptions::new().max_connections(1).connect(&url).await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    drop(admin);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&format!("{base}/{database}"))
        .await?;
    raw_sql(DDL).execute(&pool).await?;
    Ok(pool)
}

fn capture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(CAPTURE)?)
}

fn stored_row_from(capture: &Value, id: &str) -> Result<Value, Box<dyn Error>> {
    let rows = capture["storedRows"]
        .as_array()
        .ok_or("capture has no storedRows")?;
    let row = rows
        .iter()
        .find(|row| row["id"].as_str() == Some(id))
        .ok_or_else(|| format!("storedRows has no {id}"))?;
    Ok(row.clone())
}

fn transcript_created(capture: &Value, id: &str) -> Result<String, Box<dyn Error>> {
    let messages = capture["transcript"]["messages"]
        .as_array()
        .ok_or("capture transcript has no messages")?;
    let created = messages
        .iter()
        .find(|message| message["id"].as_str() == Some(id))
        .and_then(|message| message["createdAt"].as_str())
        .ok_or_else(|| format!("transcript createdAt for {id} missing"))?;
    Ok(created.to_owned())
}

/// The rows a turn stores: each capture `storedRows` row with the `createdAt`
/// the transcript recorded for that immutable id — the exact form `RowSink`
/// receives at turn end.
fn turn_rows(capture: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let stored = capture["storedRows"]
        .as_array()
        .ok_or("capture has no storedRows")?;
    let mut rows = Vec::with_capacity(stored.len());
    for row in stored {
        let id = row["id"].as_str().ok_or("stored row has no id")?;
        let created = transcript_created(capture, id)?;
        let mut row = row.clone();
        row.as_object_mut()
            .ok_or("stored row is not an object")?
            .insert("createdAt".to_owned(), json!(created));
        rows.push(row);
    }
    Ok(rows)
}

async fn seed_thread(pool: &PgPool, thread_id: &str, resource_id: &str) -> Result<(), Box<dyn Error>> {
    save_thread(
        pool,
        NewMemoryThread {
            id: thread_id,
            resource_id,
            title: "",
            metadata: None,
            created_at: THREAD_BASELINE,
            updated_at: THREAD_BASELINE,
        },
        None,
    )
    .await?;
    Ok(())
}

async fn seed_fence(pool: &PgPool, run_id: &str, generation: i64, owner_id: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.mastra_memory_run_fences ("runId", generation, "ownerId")
           VALUES ($1, $2, $3)"#,
    )
    .bind(run_id)
    .bind(generation)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(())
}

fn refusal(result: Result<(), FactoryError>) -> Result<String, Box<dyn Error>> {
    match result {
        Ok(()) => Err("expected the sink to refuse the rows".to_owned().into()),
        Err(error) => Ok(error.0),
    }
}

/// The turn's own blocking lane: the sink is built on the caller's handle
/// and saved from inside `spawn_blocking`, never on the reactor.
async fn save_in_lane(
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
    rows: Vec<Value>,
) -> Result<Result<(), FactoryError>, tokio::task::JoinError> {
    let handle = Handle::current();
    let sink = PgTurnRowSink::new(handle.clone(), pool, scope);
    let mut sink = match fence {
        Some(fence) => sink.with_fence(fence),
        None => sink,
    };
    handle.spawn_blocking(move || sink.save(&rows)).await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_stores_parsed_rows_and_reloads_them_as_ordered_history() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    // Async load ahead of the blocking lane: the thread holds no rows yet.
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a fresh thread must load empty");

    // The turn's sink runs inside the owned blocking lane, on the caller's
    // runtime handle; the lane blocks on it, never the reactor.
    let handle = Handle::current();
    let lane_rows = rows.clone();
    let mut sink = PgTurnRowSink::new(handle.clone(), pool.clone(), scope.clone());
    let saved = handle.spawn_blocking(move || sink.save(&lane_rows)).await?;
    assert!(saved.is_ok(), "the blocking lane must store the parsed rows: {saved:?}");

    let history = load_thread_history(&pool, scope.turn_scope()).await?;
    let loaded = history.stored_rows()?;
    assert_eq!(loaded.len(), 2, "both stored rows must reload");
    let first = loaded.first().ok_or("signal row missing")?;
    let second = loaded.get(1).ok_or("assistant row missing")?;

    // Ordered history: the signal (.336Z) precedes the assistant (.412Z).
    assert_eq!(first["id"], json!(SIGNAL_ID));
    assert_eq!(second["id"], json!(ASSISTANT_ID));
    assert_eq!(first["createdAt"], json!(SIGNAL_AT));
    assert_eq!(second["createdAt"], json!(ASSISTANT_AT));

    // Each loaded row is the capture's stored row, field for field, with the
    // transcript's recorded timestamp.
    for (index, row) in loaded.iter().enumerate() {
        let id = row["id"].as_str().ok_or("loaded row has no id")?;
        let stored = stored_row_from(&capture, id)?;
        assert_eq!(row["role"], stored["role"], "row {index} role");
        assert_eq!(row["type"], stored["type"], "row {index} type");
        assert_eq!(row["threadId"], stored["threadId"], "row {index} thread");
        assert_eq!(row["resourceId"], stored["resourceId"], "row {index} resource");
        assert_eq!(
            row["createdAt"],
            json!(transcript_created(&capture, id)?),
            "row {index} createdAt"
        );
        assert_eq!(
            js_stringify(&JsValue::from(&row["content"])),
            js_stringify(&JsValue::from(&stored["content"])),
            "row {index} content must survive byte for byte"
        );
    }

    // The durable history feeds the source chat history: user signal first,
    // assistant reply second, exact captured texts.
    let chat = chat_history(&loaded)?;
    assert_eq!(chat.len(), 2, "chat history must hold both turns");
    let user_turn = chat.first().ok_or("user turn missing")?;
    let assistant_turn = chat.get(1).ok_or("assistant turn missing")?;
    assert_eq!(user_turn["role"], json!("user"));
    assert_eq!(user_turn["content"], json!("live controller oracle"));
    assert_eq!(assistant_turn["role"], json!("assistant"));
    assert_eq!(assistant_turn["content"], json!("oracle:live controller oracle"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_refuses_malformed_and_foreign_rows_before_writing() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    // A foreign thread bound on the assistant row: refused, and nothing
    // written — the fail-before-write guarantee.
    let mut foreign_thread = rows.clone();
    foreign_thread
        .get_mut(1)
        .ok_or("assistant row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .insert("threadId".to_owned(), json!("elsewhere-thread"));
    let message = refusal(save_in_lane(pool.clone(), scope.clone(), None, foreign_thread).await?)?;
    assert_eq!(
        message,
        format!(
            "stored row 1 ({ASSISTANT_ID}) is scoped to thread Some(\"elsewhere-thread\") resource Some(\"local\"), outside the turn scope"
        )
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a refused save must write nothing");

    // A non-RFC3339 timestamp on the signal row: refused before any write.
    let mut bad_stamp = rows.clone();
    bad_stamp
        .first_mut()
        .ok_or("signal row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .insert("createdAt".to_owned(), json!("2026-12-09 07:53:12"));
    let message = refusal(save_in_lane(pool.clone(), scope.clone(), None, bad_stamp).await?)?;
    assert_eq!(
        message,
        format!(
            "stored row 0 ({SIGNAL_ID}) has a non-RFC3339 createdAt \"2026-12-09 07:53:12\""
        )
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a refused save must write nothing");

    // A system role: outside the stored signal and assistant roles.
    let mut system_role = rows.clone();
    system_role
        .get_mut(1)
        .ok_or("assistant row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .insert("role".to_owned(), json!("system"));
    let message = refusal(save_in_lane(pool.clone(), scope.clone(), None, system_role).await?)?;
    assert_eq!(
        message,
        format!(
            "stored row 1 ({ASSISTANT_ID}) has role \"system\", outside the stored signal and assistant roles"
        )
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a refused save must write nothing");

    // A well-formed re-save under the same scope still succeeds afterwards:
    // the refusals poisoned nothing.
    let saved = save_in_lane(pool.clone(), scope.clone(), None, rows).await?;
    assert!(saved.is_ok(), "a clean save must follow the refusals: {saved:?}");
    let history = load_thread_history(&pool, scope.turn_scope()).await?;
    assert_eq!(history.rows().len(), 2, "the clean save must store both rows");
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn parse_turn_rows_keeps_immutable_ids_and_rejects_missing_fields() -> Result<(), Box<dyn Error>> {
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let assistant_row = rows.get(1).ok_or("assistant row missing")?;
    let messages = parse_turn_rows(SCOPE, &rows)?;
    assert_eq!(messages.len(), 2, "both rows must parse");
    let signal = messages.first().ok_or("signal message missing")?;
    let assistant = messages.get(1).ok_or("assistant message missing")?;
    assert_eq!(signal.id, SIGNAL_ID, "the signal id must survive verbatim");
    assert_eq!(signal.role, "signal");
    assert_eq!(signal.msg_type, Some("user"));
    assert_eq!(signal.created_at, SIGNAL_AT);
    assert_eq!(signal.thread_id, Some(THREAD_ID));
    assert_eq!(signal.resource_id, Some(RESOURCE_ID));
    assert_eq!(
        assistant.id, ASSISTANT_ID,
        "the assistant id must survive verbatim"
    );
    assert_eq!(assistant.role, "assistant");
    assert_eq!(assistant.msg_type, Some("v2"));
    assert_eq!(assistant.created_at, ASSISTANT_AT);

    // A row with no `type`: explicit types only, no fallback.
    let mut missing_type = rows.clone();
    missing_type
        .first_mut()
        .ok_or("signal row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .remove("type");
    let error = parse_turn_rows(SCOPE, &missing_type)
        .err()
        .ok_or("a row without type must be refused")?;
    assert_eq!(
        error.to_string(),
        format!("stored row 0 ({SIGNAL_ID}) has no string type")
    );

    // A row with no `createdAt`: no fallback timestamp.
    let mut missing_stamp = rows.clone();
    missing_stamp
        .first_mut()
        .ok_or("signal row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .remove("createdAt");
    let error = parse_turn_rows(SCOPE, &missing_stamp)
        .err()
        .ok_or("a row without createdAt must be refused")?;
    assert_eq!(
        error.to_string(),
        format!("stored row 0 ({SIGNAL_ID}) has no createdAt")
    );

    // The stored-row projection round-trips a loaded message exactly.
    let message = MemoryMessage {
        id: ASSISTANT_ID.to_owned(),
        thread_id: THREAD_ID.to_owned(),
        resource_id: Some(RESOURCE_ID.to_owned()),
        role: "assistant".to_owned(),
        content: JsValue::from(assistant_row),
        msg_type: Some("v2".to_owned()),
        created_at: ASSISTANT_AT.to_owned(),
    };
    let projected = stored_row(&message);
    assert_eq!(projected["id"], json!(ASSISTANT_ID));
    assert_eq!(projected["role"], json!("assistant"));
    assert_eq!(projected["type"], json!("v2"));
    assert_eq!(projected["threadId"], json!(THREAD_ID));
    assert_eq!(projected["resourceId"], json!(RESOURCE_ID));
    assert_eq!(projected["createdAt"], json!(ASSISTANT_AT));
    assert_eq!(
        js_stringify(&JsValue::from(&projected["content"])),
        js_stringify(&JsValue::from(assistant_row)),
        "projected content must match the source byte for byte"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_claims_the_run_fence_and_translates_store_errors() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_fence(&pool, "run-1", 5, "owner-a").await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    // A save under a stale generation: the store refuses, and the refusal's
    // own message becomes the FactoryError verbatim.
    let message = refusal(
        save_in_lane(
            pool.clone(),
            scope.clone(),
            Some(RunFence::new("run-1", 4, "owner-a")),
            rows.clone(),
        )
        .await?,
    )?;
    assert_eq!(
        message,
        "Rejected saveTurnMessages for run run-1: generation 4 held by owner-a is no longer the run's current claim."
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a fence refusal must write nothing");

    // The same rows under the current generation store cleanly.
    let saved = save_in_lane(
        pool.clone(),
        scope.clone(),
        Some(RunFence::new("run-1", 5, "owner-a")),
        rows,
    )
    .await?;
    assert!(saved.is_ok(), "the current fence must accept the save: {saved:?}");
    let history = load_thread_history(&pool, scope.turn_scope()).await?;
    assert_eq!(history.rows().len(), 2, "the fenced save must store both rows");
    Ok(())
}