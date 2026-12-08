//! `mastra_notifications` persistence against a real PostgreSQL server, using the schema captured
//! from the shipped `NotificationsPG` (`tests/fixtures/mastra_notifications.sql`).
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! The variable must name a disposable database; each test uses its own schema.

use std::error::Error;
use std::sync::Arc;

use mastra_pg::notifications::{
    DueQuery, NewNotification, NotificationRow, NotificationStatus, create_or_coalesce, get,
    list_due, mark_delivered, record_delivery_failure, update_status,
};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

type TestResult = Result<(), Box<dyn Error>>;

const DDL: &str = include_str!("fixtures/mastra_notifications.sql");

fn database_url() -> Result<String, Box<dyn Error>> {
    std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable PostgreSQL database".into())
}

async fn pool_for(schema: &str, max_connections: u32) -> Result<PgPool, Box<dyn Error>> {
    let url = database_url()?;
    let search_path = schema.to_owned();
    let pool = PgPoolOptions::new()
        .max_connections(max_connections)
        .after_connect(move |conn, _meta| {
            let search_path = search_path.clone();
            Box::pin(async move {
                sqlx::query(&format!("SET search_path TO {search_path}"))
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(&url)
        .await?;
    Ok(pool)
}

async fn fresh_pool(schema: &str, max_connections: u32) -> Result<PgPool, Box<dyn Error>> {
    let admin = PgPool::connect(&database_url()?).await?;
    sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await?;
    admin.close().await;
    let pool = pool_for(schema, max_connections).await?;
    sqlx::raw_sql(DDL).execute(&pool).await?;
    Ok(pool)
}

fn base(id: &str) -> NewNotification<'_> {
    NewNotification {
        id,
        thread_id: "thread-1",
        source: "gitlab",
        kind: "mention",
        priority: None,
        summary: "summary",
        payload: None,
        resource_id: Some("res-1"),
        agent_id: Some("agent-1"),
        source_id: Some("src-1"),
        dedupe_key: None,
        coalesce_key: None,
        attributes: None,
        metadata: None,
        deliver_at_ms: None,
        summary_at_ms: None,
        delivery_reason: None,
        now_ms: 1_700_000_000_000,
    }
}

async fn count_rows(pool: &PgPool) -> Result<i64, Box<dyn Error>> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM mastra_notifications")
        .fetch_one(pool)
        .await?)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn dedupe_key_folds_into_one_pending_row_with_merged_fields() -> TestResult {
    let pool = fresh_pool("notif_dedupe", 2).await?;
    let payload = json!({"a": 1});
    let attributes_first = json!({"x": 1});
    let metadata_first = json!({"m": 1});
    let first = NewNotification {
        summary: "first",
        payload: Some(&payload),
        priority: Some("high"),
        dedupe_key: Some("d1"),
        attributes: Some(&attributes_first),
        metadata: Some(&metadata_first),
        ..base("n1")
    };
    let created = create_or_coalesce(&pool, &first).await?;
    assert_eq!(created.id, "n1");
    assert_eq!(created.coalesced_count, 1);
    assert_eq!(created.status, NotificationStatus::Pending);
    assert_eq!(created.created_at_ms, 1_700_000_000_000);
    assert_eq!(created.updated_at_ms, 1_700_000_000_000);

    let attributes_second = json!({"y": 2});
    let second = NewNotification {
        id: "n2",
        now_ms: 1_700_000_005_000,
        summary: "second",
        dedupe_key: Some("d1"),
        attributes: Some(&attributes_second),
        ..base("n2")
    };
    let coalesced = create_or_coalesce(&pool, &second).await?;

    assert_eq!(coalesced.id, "n1", "the second notice folds into the first row");
    assert_eq!(coalesced.coalesced_count, 2);
    assert_eq!(coalesced.summary, "second", "summary is replaced");
    assert_eq!(coalesced.payload, Some(json!({"a": 1})), "omitted payload is kept");
    assert_eq!(coalesced.priority, "high", "omitted priority is kept");
    assert_eq!(
        coalesced.attributes,
        Some(json!({"x": 1, "y": 2})),
        "attributes shallow-merge"
    );
    assert_eq!(coalesced.metadata, Some(json!({"m": 1})), "metadata kept when omitted");
    assert_eq!(coalesced.created_at_ms, 1_700_000_000_000, "creation time is kept");
    assert_eq!(coalesced.updated_at_ms, 1_700_000_005_000, "update time moves forward");
    assert_eq!(count_rows(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn coalescing_is_scoped_to_thread_agent_and_pending_status() -> TestResult {
    let pool = fresh_pool("notif_scope", 2).await?;
    create_or_coalesce(&pool, &NewNotification { dedupe_key: Some("d"), ..base("a") }).await?;

    let other_thread = NewNotification {
        id: "b",
        thread_id: "thread-2",
        dedupe_key: Some("d"),
        ..base("b")
    };
    let other_agent = NewNotification {
        id: "c",
        agent_id: Some("agent-2"),
        dedupe_key: Some("d"),
        ..base("c")
    };
    let no_agent = NewNotification {
        id: "d",
        agent_id: None,
        dedupe_key: Some("d"),
        ..base("d")
    };
    for input in [&other_thread, &other_agent, &no_agent] {
        let row = create_or_coalesce(&pool, input).await?;
        assert_eq!(row.id, input.id, "no coalesce across thread/agent scope");
        assert_eq!(row.coalesced_count, 1);
    }

    // Once the original is delivered it is no longer a coalescing candidate.
    mark_delivered(&pool, "thread-1", "a", "sig-1", 1_700_000_001_000).await?;
    let after = create_or_coalesce(&pool, &NewNotification { dedupe_key: Some("d"), ..base("e") })
        .await?;
    assert_eq!(after.id, "e", "a delivered row is not folded into");
    assert_eq!(count_rows(&pool).await?, 5);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn concurrent_creates_with_one_key_produce_exactly_one_row() -> TestResult {
    let pool = Arc::new(fresh_pool("notif_race", 8).await?);
    let mut tasks = Vec::new();
    for index in 0..8 {
        let pool = Arc::clone(&pool);
        tasks.push(tokio::spawn(async move {
            let id = format!("race-{index}");
            let input = NewNotification {
                dedupe_key: Some("race"),
                ..base(&id)
            };
            create_or_coalesce(&pool, &input).await.map(|row| row.id)
        }));
    }
    for task in tasks {
        task.await??;
    }
    assert_eq!(count_rows(&pool).await?, 1);
    let row: i32 = sqlx::query_scalar("SELECT \"coalescedCount\" FROM mastra_notifications")
        .fetch_one(&*pool)
        .await?;
    assert_eq!(row, 8, "every concurrent create is counted once");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn due_listing_uses_deliver_and_summary_times_oldest_first() -> TestResult {
    let pool = fresh_pool("notif_due", 2).await?;
    create_or_coalesce(
        &pool,
        &NewNotification { id: "deliver-5000", deliver_at_ms: Some(5_000), ..base("deliver-5000") },
    )
    .await?;
    create_or_coalesce(
        &pool,
        &NewNotification { summary_at_ms: Some(3_000), ..base("summary-3000") },
    )
    .await?;
    create_or_coalesce(
        &pool,
        &NewNotification { deliver_at_ms: Some(9_000), ..base("deliver-9000") },
    )
    .await?;
    create_or_coalesce(&pool, &base("untimed")).await?;

    let early = list_due(&pool, DueQuery { now_ms: 4_000, agent_id: None, resource_id: None, limit: None })
        .await?;
    assert_eq!(ids(&early), vec!["summary-3000"]);

    let later = list_due(&pool, DueQuery { now_ms: 10_000, agent_id: None, resource_id: None, limit: None })
        .await?;
    assert_eq!(ids(&later), vec!["summary-3000", "deliver-5000", "deliver-9000"]);

    let limited = list_due(
        &pool,
        DueQuery { now_ms: 10_000, agent_id: None, resource_id: None, limit: Some(1) },
    )
    .await?;
    assert_eq!(ids(&limited), vec!["summary-3000"]);

    update_status(&pool, "thread-1", &["summary-3000".to_owned()], NotificationStatus::Seen, 10_500)
        .await?;
    let seen = get(&pool, "thread-1", "summary-3000").await?.ok_or("row missing")?;
    assert_eq!(seen.status, NotificationStatus::Seen);
    assert_eq!(seen.seen_at_ms, Some(10_500));
    let remaining = list_due(&pool, DueQuery { now_ms: 10_000, agent_id: None, resource_id: None, limit: None })
        .await?;
    assert_eq!(ids(&remaining), vec!["deliver-5000", "deliver-9000"], "seen rows leave the due list");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn delivery_failures_persist_across_reconnect_and_stop_at_the_attempt_ceiling() -> TestResult {
    let pool = fresh_pool("notif_failure", 2).await?;
    create_or_coalesce(&pool, &base("n1")).await?;

    let first = record_delivery_failure(&pool, "thread-1", "n1", 1_700_000_010_000, "boom", 5).await?;
    assert_eq!(first.delivery_attempts, 1);
    assert_eq!(first.last_delivery_error.as_deref(), Some("boom"));
    assert_eq!(first.last_delivery_attempt_at_ms, Some(1_700_000_010_000));
    assert_eq!(first.status, NotificationStatus::Pending, "a failure below the ceiling stays pending");

    // Simulated crash: drop every connection, then read back through a new pool.
    pool.close().await;
    let restarted = pool_for("notif_failure", 2).await?;
    let durable = get(&restarted, "thread-1", "n1").await?.ok_or("row lost on restart")?;
    assert_eq!(durable.delivery_attempts, 1);
    assert_eq!(durable.last_delivery_error.as_deref(), Some("boom"));

    for attempt in 2..=4 {
        let row = record_delivery_failure(&restarted, "thread-1", "n1", 1_700_000_010_000 + attempt, "boom", 5).await?;
        assert_eq!(row.delivery_attempts, attempt as i32);
        assert_eq!(row.status, NotificationStatus::Pending);
    }

    let ceiling = record_delivery_failure(&restarted, "thread-1", "n1", 1_700_000_020_000, "final", 5).await?;
    assert_eq!(ceiling.delivery_attempts, 5);
    assert_eq!(ceiling.status, NotificationStatus::Failed, "the fifth failure marks the row failed");
    assert_eq!(ceiling.last_delivery_error.as_deref(), Some("final"));

    let beyond = record_delivery_failure(&restarted, "thread-1", "n1", 1_700_000_030_000, "after", 5).await?;
    assert_eq!(beyond.delivery_attempts, 5, "the count saturates at the ceiling");
    assert_eq!(beyond.status, NotificationStatus::Failed);
    assert_eq!(beyond.last_delivery_attempt_at_ms, Some(1_700_000_030_000));

    let due = list_due(&restarted, DueQuery { now_ms: 40_000, agent_id: None, resource_id: None, limit: None }).await?;
    assert!(due.is_empty(), "a failed row is no longer due");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL pointing at a disposable PostgreSQL database"]
async fn first_delivered_signal_wins_and_missing_rows_are_reported() -> TestResult {
    let pool = fresh_pool("notif_delivered", 2).await?;
    create_or_coalesce(&pool, &base("n1")).await?;

    let first = mark_delivered(&pool, "thread-1", "n1", "sig-1", 1_700_000_001_000).await?;
    assert_eq!(first.status, NotificationStatus::Delivered);
    assert_eq!(first.delivered_signal_id.as_deref(), Some("sig-1"));
    assert_eq!(first.delivered_at_ms, Some(1_700_000_001_000));

    let second = mark_delivered(&pool, "thread-1", "n1", "sig-2", 1_700_000_002_000).await?;
    assert_eq!(second.delivered_signal_id.as_deref(), Some("sig-1"), "first signal is kept");
    assert_eq!(second.delivered_at_ms, Some(1_700_000_001_000));

    let missing = record_delivery_failure(&pool, "thread-1", "nope", 1_700_000_003_000, "boom", 5).await;
    assert!(missing.is_err(), "an attempt on a missing row must not succeed silently");
    Ok(())
}

fn ids(rows: &[NotificationRow]) -> Vec<&str> {
    rows.iter().map(|row| row.id.as_str()).collect()
}

