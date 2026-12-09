//! Controller turn rows on a disposable PostgreSQL: the pinned live capture's stored rows
//! round-trip through the canonical message tables, and a write that would cross a thread or
//! resource boundary fails without changing any row.
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.

use mastra_pg::controller_turn_messages::{
    ControllerThreadScope, TurnRowError, load_turn_rows, save_turn_rows,
};
use mastra_pg::memory_threads::{NewMemoryThread, save_thread};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};

const LIVE: &str = include_str!("../parity/factory-live-controller-http-original.json");
const DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");
const RESET: &str =
    "DROP TABLE IF EXISTS public.mastra_threads, public.mastra_messages, public.mastra_memory_run_fences CASCADE";
const THREAD: &str = "live-http-thread";
const RESOURCE: &str = "local";

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn recorded_turn_rows_round_trip_and_foreign_writes_fail_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = PgPoolOptions::new().max_connections(4).connect(&url).await?;
    sqlx::raw_sql(RESET).execute(&pool).await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    let recorded = recorded_rows()?;
    let scope = ControllerThreadScope {
        thread_id: THREAD,
        resource_id: RESOURCE,
    };
    save_thread(&pool, new_thread(THREAD, RESOURCE), None).await?;

    let saved = save_turn_rows(&pool, scope, &recorded).await?;
    assert_eq!(saved, recorded, "stored rows read back exactly as recorded");

    let loaded = load_turn_rows(&pool, scope).await?;
    assert_eq!(loaded, recorded, "history reads the recorded rows in order");
    assert_eq!(loaded[0]["role"], "signal");
    assert_eq!(loaded[0]["type"], "user");
    assert_eq!(loaded[1]["role"], "assistant");
    assert_eq!(loaded[1]["type"], "v2");
    assert_eq!(loaded[0]["createdAt"], "2026-12-09T07:53:12.336Z");
    assert_eq!(loaded[1]["createdAt"], "2026-12-09T07:53:12.412Z");

    let wrong_resource = ControllerThreadScope {
        thread_id: THREAD,
        resource_id: "someone-else",
    };
    assert!(
        load_turn_rows(&pool, wrong_resource).await?.is_empty(),
        "another resource reads none of the thread's rows"
    );
    let error = save_turn_rows(&pool, wrong_resource, &recorded)
        .await
        .expect_err("a thread under another resource must refuse the write");
    assert!(matches!(error, TurnRowError::Thread(_)), "got {error:?}");

    let colliding = vec![
        json!({"id": "fresh-row", "role": "assistant", "type": "v2", "createdAt": "2026-12-09T07:53:13.000Z",
               "threadId": THREAD, "resourceId": RESOURCE, "content": {"format": 2, "parts": []}}),
        recorded[1].clone(),
    ];
    save_thread(&pool, new_thread("other-thread", RESOURCE), None).await?;
    sqlx::query(
        "INSERT INTO public.mastra_messages (id, thread_id, content, role, type, \"createdAt\", \"resourceId\") \
         VALUES ($1, 'other-thread', '{}', 'assistant', 'v2', '2026-12-09 07:53:12.412', $2)",
    )
    .bind(recorded[1]["id"].as_str().expect("recorded id"))
    .bind(RESOURCE)
    .execute(&pool)
    .await?;
    let foreign = recorded[1]["id"].as_str().expect("recorded id");
    let error = save_turn_rows(&pool, scope, &colliding)
        .await
        .expect_err("a message id stored for another thread must refuse the write");
    assert!(
        matches!(error, TurnRowError::MessageOwnedElsewhere { message_id } if message_id == foreign),
        "got {error:?}"
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.mastra_messages WHERE id = 'fresh-row'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(count, 0, "no row of the refused batch was written");
    let owner: (String, String) = sqlx::query_as(
        "SELECT thread_id, \"resourceId\" FROM public.mastra_messages WHERE id = $1",
    )
    .bind(foreign)
    .fetch_one(&pool)
    .await?;
    assert_eq!(owner, ("other-thread".to_owned(), RESOURCE.to_owned()), "the foreign row keeps its owner");

    save_thread(&pool, new_thread("moved-thread", RESOURCE), None).await?;
    sqlx::query("UPDATE public.mastra_threads SET \"resourceId\" = 'elsewhere' WHERE id = $1")
        .bind("moved-thread")
        .execute(&pool)
        .await?;
    let moved = ControllerThreadScope {
        thread_id: "moved-thread",
        resource_id: RESOURCE,
    };
    let error = save_turn_rows(&pool, moved, &colliding)
        .await
        .expect_err("a thread moved to another resource must refuse the write");
    assert!(matches!(error, TurnRowError::Thread(_)), "got {error:?}");
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.mastra_messages WHERE thread_id = 'moved-thread'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn row_naming_another_thread_within_the_batch_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = PgPoolOptions::new().max_connections(4).connect(&url).await?;
    sqlx::raw_sql(RESET).execute(&pool).await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    save_thread(&pool, new_thread(THREAD, RESOURCE), None).await?;
    save_thread(&pool, new_thread("other-thread", RESOURCE), None).await?;
    let recorded = recorded_rows()?;
    let mut stray = recorded[0].clone();
    stray["id"] = json!("stray-row");
    stray["threadId"] = json!("other-thread");
    let scope = ControllerThreadScope {
        thread_id: THREAD,
        resource_id: RESOURCE,
    };
    let error = save_turn_rows(&pool, scope, &[recorded[0].clone(), stray])
        .await
        .expect_err("a row of another thread in the batch must refuse the write");
    assert!(matches!(error, TurnRowError::MessageOwnedElsewhere { .. }), "got {error:?}");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM public.mastra_messages")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0, "the valid row of the refused batch was not written");
    Ok(())
}

/// The capture's `storedRows` select omits the row date; each message's `createdAt` is the
/// one the recorded network messages carry for the same id.
fn recorded_rows() -> Result<Vec<Value>, serde_json::Error> {
    let capture: Value = serde_json::from_str(LIVE)?;
    let dates: Vec<(String, String)> = capture["transcript"]["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter_map(|m| {
                    Some((m["id"].as_str()?.to_owned(), m["createdAt"].as_str()?.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(capture["storedRows"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| {
                    let mut row = row.clone();
                    let date = dates
                        .iter()
                        .find(|(id, _)| Some(id.as_str()) == row["id"].as_str())
                        .map_or(Value::Null, |(_, date)| Value::String(date.clone()));
                    row["createdAt"] = date;
                    row
                })
                .collect()
        })
        .unwrap_or_default())
}

fn new_thread<'a>(id: &'a str, resource: &'a str) -> NewMemoryThread<'a> {
    NewMemoryThread {
        id,
        resource_id: resource,
        title: "turn rows",
        metadata: None,
        created_at: "2026-12-09T07:53:12.000Z",
        updated_at: "2026-12-09T07:53:12.000Z",
    }
}
