use std::{
    error::Error,
    future::Future,
    str::FromStr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_pg::notifications::{Receipt, receive};
use serde_json::{Value, json};
use sqlx::{
    Connection, PgConnection, PgPool, Row, postgres::PgConnectOptions, postgres::PgPoolOptions,
};
use tokio::sync::Barrier;

const SCHEMA: &str = include_str!("../../parity/whole-schema-mastra.sql");
const THREAD: &str = "notification-thread";
const RESOURCE: &str = "notification-resource";
const AGENT: &str = "notification-agent";
const KIND: &str = "pull-request-updated";
static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

fn admin_url() -> Result<String, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    if !["127.0.0.1", "localhost", "::1"].contains(&host) {
        return Err(format!("SCARLETT_PG_TEST_URL must be local, got {host}").into());
    }
    Ok(url)
}

async fn with_database<F, Fut>(body: F) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(PgPool) -> Fut,
    Fut: Future<Output = Result<(), Box<dyn Error>>>,
{
    let admin_url = admin_url()?;
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let database = format!(
        "notification_receipt_{}_{}_{}",
        std::process::id(),
        nanos,
        NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
    );
    let mut admin = PgConnection::connect(&admin_url).await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&mut admin)
        .await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(PgConnectOptions::from_str(&admin_url)?.database(&database))
        .await?;
    let outcome: Result<(), Box<dyn Error>> = async {
        sqlx::raw_sql(SCHEMA).execute(&pool).await?;
        body(pool.clone()).await
    }
    .await;
    pool.close().await;
    sqlx::query(&format!(
        "DROP DATABASE IF EXISTS \"{database}\" WITH (FORCE)"
    ))
    .execute(&mut admin)
    .await?;
    admin.close().await?;
    outcome
}

fn signal(suffix: &str, kind: &str, dedupe_key: Option<&str>, coalesce_key: Option<&str>) -> Value {
    json!({
        "source": "gitlab",
        "kind": kind,
        "priority": "high",
        "summary": format!("summary {suffix}"),
        "payload": {"revision": suffix},
        "sourceId": format!("source-{suffix}"),
        "dedupeKey": dedupe_key,
        "coalesceKey": coalesce_key,
        "attributes": {"attribute": suffix},
        "metadata": {"metadata": suffix}
    })
}

async fn receive_once(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    agent: &str,
    signal: &Value,
) -> Result<Receipt, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let receipt = receive(&mut transaction, thread, resource, agent, signal).await?;
    transaction.commit().await?;
    Ok(receipt)
}

async fn notification_count(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM public.mastra_notifications")
        .fetch_one(pool)
        .await
}

async fn row_for(
    pool: &PgPool,
    thread: &str,
    id: &str,
) -> Result<sqlx::postgres::PgRow, sqlx::Error> {
    sqlx::query(
        r#"SELECT id, "threadId", source, kind, priority, status, summary, payload,
                  "resourceId", "agentId", "sourceId", "dedupeKey", "coalesceKey",
                  "coalescedCount", attributes, metadata
           FROM public.mastra_notifications WHERE "threadId" = $1 AND id = $2"#,
    )
    .bind(thread)
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn receive_creates_pending_receipt_with_exact_identity_and_keys() -> Result<(), Box<dyn Error>>
{
    with_database(|pool| async move {
        let input = signal("first", KIND, Some("delivery-1"), Some("target-1"));
        let receipt = receive_once(&pool, THREAD, RESOURCE, AGENT, &input).await?;

        assert_eq!(receipt.coalesced_count, 1);
        let row = row_for(&pool, THREAD, &receipt.id).await?;
        assert_eq!(row.try_get::<String, _>("id")?, receipt.id);
        assert_eq!(row.try_get::<String, _>("threadId")?, THREAD);
        assert_eq!(row.try_get::<String, _>("source")?, "gitlab");
        assert_eq!(row.try_get::<String, _>("kind")?, KIND);
        assert_eq!(row.try_get::<String, _>("priority")?, "high");
        assert_eq!(row.try_get::<String, _>("status")?, "pending");
        assert_eq!(row.try_get::<String, _>("summary")?, "summary first");
        assert_eq!(
            row.try_get::<Value, _>("payload")?,
            json!({"revision":"first"})
        );
        assert_eq!(row.try_get::<String, _>("resourceId")?, RESOURCE);
        assert_eq!(row.try_get::<String, _>("agentId")?, AGENT);
        assert_eq!(row.try_get::<String, _>("sourceId")?, "source-first");
        assert_eq!(row.try_get::<String, _>("dedupeKey")?, "delivery-1");
        assert_eq!(row.try_get::<String, _>("coalesceKey")?, "target-1");
        assert_eq!(row.try_get::<i32, _>("coalescedCount")?, 1);
        assert_eq!(
            row.try_get::<Value, _>("attributes")?,
            json!({"attribute":"first"})
        );
        assert_eq!(
            row.try_get::<Value, _>("metadata")?,
            json!({"metadata":"first"})
        );
        assert_eq!(notification_count(&pool).await?, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn receive_coalesces_pending_dedupe_key_and_refreshes_summary_and_payload()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let first = signal("first", KIND, Some("same-delivery"), Some("old-target"));
        let initial = receive_once(&pool, THREAD, RESOURCE, AGENT, &first).await?;
        let next = signal("second", KIND, Some("same-delivery"), Some("new-target"));
        let coalesced = receive_once(&pool, THREAD, RESOURCE, AGENT, &next).await?;

        assert_eq!(coalesced.id, initial.id);
        assert_eq!(coalesced.coalesced_count, 2);
        let row = row_for(&pool, THREAD, &initial.id).await?;
        assert_eq!(row.try_get::<String, _>("sourceId")?, "source-first");
        assert_eq!(row.try_get::<String, _>("dedupeKey")?, "same-delivery");
        assert_eq!(row.try_get::<String, _>("coalesceKey")?, "old-target");
        assert_eq!(row.try_get::<String, _>("summary")?, "summary second");
        assert_eq!(
            row.try_get::<Value, _>("payload")?,
            json!({"revision":"second"})
        );
        assert_eq!(row.try_get::<String, _>("status")?, "pending");
        assert_eq!(row.try_get::<i32, _>("coalescedCount")?, 2);
        assert_eq!(
            row.try_get::<Value, _>("attributes")?,
            json!({"attribute":"second"})
        );
        assert_eq!(
            row.try_get::<Value, _>("metadata")?,
            json!({"metadata":"second"})
        );
        assert_eq!(notification_count(&pool).await?, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn receive_coalesces_pending_coalesce_key_when_dedupe_key_differs()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let first = signal("first", KIND, Some("old-delivery"), Some("same-target"));
        let initial = receive_once(&pool, THREAD, RESOURCE, AGENT, &first).await?;
        let next = signal("second", KIND, Some("new-delivery"), Some("same-target"));
        let coalesced = receive_once(&pool, THREAD, RESOURCE, AGENT, &next).await?;

        assert_eq!(coalesced.id, initial.id);
        assert_eq!(coalesced.coalesced_count, 2);
        let row = row_for(&pool, THREAD, &initial.id).await?;
        assert_eq!(row.try_get::<String, _>("sourceId")?, "source-first");
        assert_eq!(row.try_get::<String, _>("dedupeKey")?, "old-delivery");
        assert_eq!(row.try_get::<String, _>("coalesceKey")?, "same-target");
        assert_eq!(row.try_get::<String, _>("summary")?, "summary second");
        assert_eq!(
            row.try_get::<Value, _>("payload")?,
            json!({"revision":"second"})
        );
        assert_eq!(row.try_get::<i32, _>("coalescedCount")?, 2);
        assert_eq!(notification_count(&pool).await?, 1);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn receive_keeps_dedupe_scope_isolated_by_thread_resource_agent_kind_and_source()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let first = signal("first", KIND, Some("shared-key"), Some("shared-target"));
        let initial = receive_once(&pool, THREAD, RESOURCE, AGENT, &first).await?;
        let cases = [
            ("other-thread", RESOURCE, AGENT, KIND, "gitlab"),
            (THREAD, "other-resource", AGENT, KIND, "gitlab"),
            (THREAD, RESOURCE, "other-agent", KIND, "gitlab"),
            (THREAD, RESOURCE, AGENT, "other-kind", "gitlab"),
            (THREAD, RESOURCE, AGENT, KIND, "github"),
        ];

        for (index, (thread, resource, agent, kind, source)) in cases.into_iter().enumerate() {
            let mut input = signal(
                &format!("scope-{index}"),
                kind,
                Some("shared-key"),
                Some("shared-target"),
            );
            input["source"] = json!(source);
            let receipt = receive_once(&pool, thread, resource, agent, &input).await?;
            assert_ne!(
                receipt.id, initial.id,
                "scope case {index} must not coalesce"
            );
            assert_eq!(receipt.coalesced_count, 1, "scope case {index}");
        }

        assert_eq!(notification_count(&pool).await?, 6);
        let original = row_for(&pool, THREAD, &initial.id).await?;
        assert_eq!(original.try_get::<i32, _>("coalescedCount")?, 1);
        assert_eq!(original.try_get::<String, _>("summary")?, "summary first");
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn receive_starts_fresh_records_after_pending_rows_become_delivered_or_failed()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        for (index, terminal_status) in ["delivered", "failed"].into_iter().enumerate() {
            let key = format!("terminal-key-{index}");
            let input = signal(&format!("terminal-{index}"), KIND, Some(&key), None);
            let previous = receive_once(&pool, THREAD, RESOURCE, AGENT, &input).await?;
            sqlx::query(
                "UPDATE public.mastra_notifications SET status = $3 WHERE \"threadId\" = $1 AND id = $2",
            )
            .bind(THREAD)
            .bind(&previous.id)
            .bind(terminal_status)
            .execute(&pool)
            .await?;

            let fresh = receive_once(&pool, THREAD, RESOURCE, AGENT, &input).await?;
            assert_ne!(fresh.id, previous.id, "{terminal_status} row cannot dedupe");
            assert_eq!(fresh.coalesced_count, 1);
            assert_eq!(row_for(&pool, THREAD, &previous.id).await?.try_get::<String, _>("status")?, terminal_status);
            assert_eq!(row_for(&pool, THREAD, &fresh.id).await?.try_get::<String, _>("status")?, "pending");
        }

        assert_eq!(notification_count(&pool).await?, 4);
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn receive_coalesces_simultaneous_transactions_into_one_pending_row()
-> Result<(), Box<dyn Error>> {
    with_database(|pool| async move {
        let barrier = Arc::new(Barrier::new(3));
        let input = signal(
            "concurrent",
            KIND,
            Some("concurrent-delivery"),
            Some("concurrent-target"),
        );
        let task = |pool: PgPool, barrier: Arc<Barrier>, input: Value| {
            tokio::spawn(async move {
                let mut transaction = pool.begin().await?;
                barrier.wait().await;
                let receipt = receive(&mut transaction, THREAD, RESOURCE, AGENT, &input).await?;
                transaction.commit().await?;
                Ok::<Receipt, sqlx::Error>(receipt)
            })
        };
        let first = task(pool.clone(), Arc::clone(&barrier), input.clone());
        let second = task(pool.clone(), Arc::clone(&barrier), input);
        barrier.wait().await;
        let first = first.await??;
        let second = second.await??;

        assert_eq!(first.id, second.id);
        let mut counts = [first.coalesced_count, second.coalesced_count];
        counts.sort_unstable();
        assert_eq!(counts, [1, 2]);
        assert_eq!(notification_count(&pool).await?, 1);
        let row = row_for(&pool, THREAD, &first.id).await?;
        assert_eq!(row.try_get::<String, _>("status")?, "pending");
        assert_eq!(row.try_get::<i32, _>("coalescedCount")?, 2);
        Ok(())
    })
    .await
}
