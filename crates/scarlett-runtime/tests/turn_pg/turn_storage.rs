use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use scarlett_runtime::pg::controller_turn_budget::ensure_schema;
use scarlett_runtime::pg::controller_turn_messages::TurnScope;
use scarlett_runtime::pg::js_value::{JsValue, js_stringify};
use scarlett_runtime::pg::memory_messages::MemoryMessage;
use scarlett_runtime::pg::memory_threads::{NewMemoryThread, save_thread};
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::controller_turn::{AsyncRowSink, RequestBudget};
use scarlett_runtime::turn::thread_history::{ThreadHistory, chat_history};
use scarlett_runtime::turn_pg::scope::{RunFence, TurnStoreScope};
use scarlett_runtime::turn_pg::sink::PgTurnRowSink;
use scarlett_runtime::turn_pg::{load_thread_history, parse_turn_rows, stored_row};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql,
};

const DDL: &str = include_str!("../pg/fixtures/memory_threads_ddl.sql");
const CAPTURE: &str =
    include_str!("../../../../rust/parity/factory-live-controller-http-original.json");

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
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    drop(admin);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&format!("{base}/{database}"))
        .await?;
    raw_sql(DDL).execute(&pool).await?;
    ensure_schema(&pool).await?;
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

async fn seed_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), Box<dyn Error>> {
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

async fn seed_fence(
    pool: &PgPool,
    run_id: &str,
    generation: i64,
    owner_id: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_memory_run_fences ("runId", generation, "ownerId")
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

async fn save_in_lane(
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
    rows: Vec<Value>,
) -> Result<(), FactoryError> {
    let sink = PgTurnRowSink::new(pool, scope);
    let mut sink = match fence {
        Some(fence) => sink.with_fence(fence),
        None => sink,
    };
    sink.save(&rows).await
}

type Reservation = Result<Option<RequestBudget>, String>;

fn budget(tokens: usize, rounds: usize) -> RequestBudget {
    RequestBudget {
        remaining_tokens: tokens,
        remaining_rounds: rounds,
    }
}

fn granted(tokens: usize, rounds: usize) -> Reservation {
    Ok(Some(budget(tokens, rounds)))
}

/// Reserves each provider request on one sink, keeping the same durable sink
/// state across calls through the async interface.
async fn reserve_in_lane(
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
    reservations: Vec<(&'static str, RequestBudget, usize)>,
) -> Vec<Reservation> {
    let sink = PgTurnRowSink::new(pool, scope);
    let mut sink = match fence {
        Some(fence) => sink.with_fence(fence),
        None => sink,
    };
    let mut results = Vec::with_capacity(reservations.len());
    for (turn, current, tokens) in reservations {
        results.push(
            sink.reserve_request(turn, current, tokens)
                .await
                .map_err(|error| error.0),
        );
    }
    results
}

async fn budget_rows(pool: &PgPool) -> Result<i64, Box<dyn Error>> {
    let rows = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_controller_turn_budgets")
        .fetch_one(pool)
        .await?;
    Ok(rows)
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_stores_parsed_rows_and_reloads_them_as_ordered_history()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a fresh thread must load empty");

    let mut sink = PgTurnRowSink::new(pool.clone(), scope.clone());
    let saved = sink.save(&rows).await;
    assert!(
        saved.is_ok(),
        "the async sink must store the parsed rows: {saved:?}"
    );

    let history = load_thread_history(&pool, scope.turn_scope()).await?;
    let loaded = history.stored_rows()?;
    assert_eq!(loaded.len(), 2, "both stored rows must reload");
    let first = loaded.first().ok_or("signal row missing")?;
    let second = loaded.get(1).ok_or("assistant row missing")?;

    assert_eq!(first["id"], json!(SIGNAL_ID));
    assert_eq!(second["id"], json!(ASSISTANT_ID));
    assert_eq!(first["createdAt"], json!(SIGNAL_AT));
    assert_eq!(second["createdAt"], json!(ASSISTANT_AT));

    for (index, row) in loaded.iter().enumerate() {
        let id = row["id"].as_str().ok_or("loaded row has no id")?;
        let stored = stored_row_from(&capture, id)?;
        assert_eq!(row["role"], stored["role"], "row {index} role");
        assert_eq!(row["type"], stored["type"], "row {index} type");
        assert_eq!(row["threadId"], stored["threadId"], "row {index} thread");
        assert_eq!(
            row["resourceId"], stored["resourceId"],
            "row {index} resource"
        );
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

    let chat = chat_history(&loaded)?;
    assert_eq!(chat.len(), 2, "chat history must hold both turns");
    let user_turn = chat.first().ok_or("user turn missing")?;
    let assistant_turn = chat.get(1).ok_or("assistant turn missing")?;
    assert_eq!(user_turn["role"], json!("user"));
    assert_eq!(user_turn["content"], json!("live controller oracle"));
    assert_eq!(assistant_turn["role"], json!("assistant"));
    assert_eq!(
        assistant_turn["content"],
        json!("oracle:live controller oracle")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_refuses_malformed_and_foreign_rows_before_writing()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let mut foreign_thread = rows.clone();
    foreign_thread
        .get_mut(1)
        .ok_or("assistant row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .insert("threadId".to_owned(), json!("elsewhere-thread"));
    let message = refusal(save_in_lane(pool.clone(), scope.clone(), None, foreign_thread).await)?;
    assert_eq!(
        message,
        format!(
            "stored row 1 ({ASSISTANT_ID}) is scoped to thread Some(\"elsewhere-thread\") resource Some(\"local\"), outside the turn scope"
        )
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a refused save must write nothing");

    let mut bad_stamp = rows.clone();
    bad_stamp
        .first_mut()
        .ok_or("signal row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .insert("createdAt".to_owned(), json!("2026-12-09 07:53:12"));
    let message = refusal(save_in_lane(pool.clone(), scope.clone(), None, bad_stamp).await)?;
    assert_eq!(
        message,
        format!("stored row 0 ({SIGNAL_ID}) has a non-RFC3339 createdAt \"2026-12-09 07:53:12\"")
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a refused save must write nothing");

    let mut system_role = rows.clone();
    system_role
        .get_mut(1)
        .ok_or("assistant row missing")?
        .as_object_mut()
        .ok_or("row is not an object")?
        .insert("role".to_owned(), json!("system"));
    let message = refusal(save_in_lane(pool.clone(), scope.clone(), None, system_role).await)?;
    assert_eq!(
        message,
        format!(
            "stored row 1 ({ASSISTANT_ID}) has role \"system\", outside the stored signal and assistant roles"
        )
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(empty.rows().is_empty(), "a refused save must write nothing");

    let saved = save_in_lane(pool.clone(), scope.clone(), None, rows).await;
    assert!(
        saved.is_ok(),
        "a clean save must follow the refusals: {saved:?}"
    );
    let history = load_thread_history(&pool, scope.turn_scope()).await?;
    assert_eq!(
        history.rows().len(),
        2,
        "the clean save must store both rows"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_allows_same_sink_updates_but_rejects_replayed_conflicts()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let mut updated = rows.clone();
    updated[1]["content"] = json!({
        "format": 2,
        "parts": [{"type": "text", "text": "incremental final content"}],
    });
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);
    let mut sink = PgTurnRowSink::new(pool.clone(), scope.clone());
    sink.save(&rows).await?;
    sink.save(&updated).await?;

    let after_update = load_thread_history(&pool, scope.turn_scope()).await?;
    let updated_row = after_update
        .stored_rows()?
        .into_iter()
        .find(|row| row["id"] == ASSISTANT_ID)
        .ok_or("updated assistant message missing")?;
    assert_eq!(
        updated_row["content"]["parts"][0]["text"],
        "incremental final content"
    );

    let rejected = save_in_lane(pool.clone(), scope.clone(), None, rows).await;
    assert!(
        rejected.is_err(),
        "a new sink must reject conflicting replay"
    );
    let after_rejection = load_thread_history(&pool, scope.turn_scope()).await?;
    let persisted = after_rejection
        .stored_rows()?
        .into_iter()
        .find(|row| row["id"] == ASSISTANT_ID)
        .ok_or("assistant message missing after rejection")?;
    assert_eq!(persisted, updated_row);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn parse_turn_rows_keeps_immutable_ids_and_rejects_missing_fields()
-> Result<(), Box<dyn Error>> {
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
async fn scoped_turn_sink_claims_the_run_fence_and_translates_store_errors()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_fence(&pool, "run-1", 5, "owner-a").await?;
    let capture = capture()?;
    let rows = turn_rows(&capture)?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let message = refusal(
        save_in_lane(
            pool.clone(),
            scope.clone(),
            Some(RunFence::new("run-1", 4, "owner-a")),
            rows.clone(),
        )
        .await,
    )?;
    assert_eq!(
        message,
        "Rejected saveTurnMessages for run run-1: generation 4 held by owner-a is no longer the run's current claim."
    );
    let empty = load_thread_history(&pool, scope.turn_scope()).await?;
    assert!(
        empty.rows().is_empty(),
        "a fence refusal must write nothing"
    );

    let saved = save_in_lane(
        pool.clone(),
        scope.clone(),
        Some(RunFence::new("run-1", 5, "owner-a")),
        rows,
    )
    .await?;
    assert!(
        saved.is_ok(),
        "the current fence must accept the save: {saved:?}"
    );
    let history = load_thread_history(&pool, scope.turn_scope()).await?;
    assert_eq!(
        history.rows().len(),
        2,
        "the fenced save must store both rows"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_budget_resumes_after_a_restart_and_exhaustion_is_none()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let first_process = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![
            ("turn-1", budget(1_000, 3), 100),
            ("turn-1", budget(900, 2), 100),
        ],
    )
    .await;
    assert_eq!(first_process, vec![granted(900, 2), granted(800, 1)]);

    // The first process is gone. Its replacement builds a new sink and starts
    // from the full allowance in memory, but storage still holds one round.
    let full = budget(131_072, 50);
    let resumed = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![
            ("turn-1", full, 100),
            ("turn-1", full, 1),
            ("turn-2", budget(500, 2), 10),
        ],
    )
    .await;
    assert_eq!(
        resumed,
        vec![granted(700, 0), Ok(None), granted(490, 1)],
        "rounds run out with tokens left, and another turn keeps its own allowance"
    );
    assert_eq!(budget_rows(&pool).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_concurrent_budget_reservations_are_durably_accounted()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);
    let opening = budget(100, 1);
    let first = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![("turn-race", opening, 100)],
    );
    let second = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![("turn-race", opening, 100)],
    );
    let (first, second) = tokio::join!(first, second);
    let outcomes: Vec<_> = first.into_iter().chain(second).flatten().collect();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(result, Ok(Some(remaining)) if *remaining == budget(0, 0)))
            .count(),
        1,
        "exactly one caller may spend the final request"
    );
    assert_eq!(
        outcomes.iter().filter(|result| matches!(result, Ok(None))).count(),
        1,
        "the other caller must observe the durable exhausted budget"
    );
    assert_eq!(budget_rows(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_budget_honours_the_run_fence_and_the_thread_scope()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_fence(&pool, "run-1", 5, "owner-a").await?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let stale = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        Some(RunFence::new("run-1", 4, "owner-a")),
        vec![("turn-1", budget(1_000, 3), 100)],
    )
    .await;
    let [Err(message)] = stale.as_slice() else {
        return Err(format!("expected one fence refusal, got {stale:?}").into());
    };
    assert_eq!(
        message,
        "Rejected reserveTurnRequest for run run-1: generation 4 held by owner-a is no longer the run's current claim."
    );
    assert_eq!(
        budget_rows(&pool).await?,
        0,
        "a fence refusal must not open a budget"
    );

    let foreign = reserve_in_lane(
        pool.clone(),
        TurnStoreScope::new(THREAD_ID, "other-resource"),
        Some(RunFence::new("run-1", 5, "owner-a")),
        vec![("turn-1", budget(1_000, 3), 100)],
    )
    .await;
    let [Err(message)] = foreign.as_slice() else {
        return Err(format!("expected one scope refusal, got {foreign:?}").into());
    };
    assert!(
        message.contains("not found in resource other-resource"),
        "unexpected refusal: {message}"
    );
    assert_eq!(budget_rows(&pool).await?, 0);

    let current = reserve_in_lane(
        pool.clone(),
        scope,
        Some(RunFence::new("run-1", 5, "owner-a")),
        vec![("turn-1", budget(1_000, 3), 100)],
    )
    .await;
    assert_eq!(current, vec![granted(900, 2)]);
    Ok(())
}
