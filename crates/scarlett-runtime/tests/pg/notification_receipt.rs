#[path = "support/mod.rs"]
mod support;

use std::{error::Error, sync::Arc};

use scarlett_runtime::pg::notifications::{Receipt, receive};
use scarlett_runtime::pg::scarlett_memory::{
    MemoryError, NewMessage, append_turn_in, ensure_thread,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::sync::Barrier;

const SCHEMA: &str = include_str!("../../../../migrations/whole-schema-scarlett.sql");
const THREAD: &str = "notification-thread";
const RESOURCE: &str = "notification-resource";
const AGENT: &str = "notification-agent";
const KIND: &str = "pull-request-updated";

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
    sqlx::query_scalar("SELECT count(*) FROM public.scarlett_notifications")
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
           FROM public.scarlett_notifications WHERE "threadId" = $1 AND id = $2"#,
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
    support::with_scratch_database(SCHEMA, |pool| async move {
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
    support::with_scratch_database(SCHEMA, |pool| async move {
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
    support::with_scratch_database(SCHEMA, |pool| async move {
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
    support::with_scratch_database(SCHEMA, |pool| async move {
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
    support::with_scratch_database(SCHEMA, |pool| async move {
        for (index, terminal_status) in ["delivered", "failed"].into_iter().enumerate() {
            let key = format!("terminal-key-{index}");
            let input = signal(&format!("terminal-{index}"), KIND, Some(&key), None);
            let previous = receive_once(&pool, THREAD, RESOURCE, AGENT, &input).await?;
            sqlx::query(
                "UPDATE public.scarlett_notifications SET status = $3 WHERE \"threadId\" = $1 AND id = $2",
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
    support::with_scratch_database(SCHEMA, |pool| async move {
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

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn transaction_rollback_discards_notification_when_signal_append_scope_mismatches()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        ensure_thread(&pool, THREAD, RESOURCE).await?;
        sqlx::query(
            r#"UPDATE scarlett_threads SET "updatedAt" = '2000-01-01 00:00:00',
                     "updatedAtZ" = '2000-01-01 00:00:00+00'
               WHERE id = $1 AND "resourceId" = $2"#,
        )
        .bind(THREAD)
        .bind(RESOURCE)
        .execute(&pool)
        .await?;
        let before: String = sqlx::query_scalar(
            r#"SELECT to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US')
               FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#,
        )
        .bind(THREAD)
        .bind(RESOURCE)
        .fetch_one(&pool)
        .await?;

        let mut transaction = pool.begin().await?;
        let input = signal("rollback", KIND, Some("rollback-key"), None);
        receive(&mut transaction, THREAD, RESOURCE, AGENT, &input).await?;
        let message = NewMessage {
            id: "signal-1",
            thread_id: THREAD,
            resource_id: RESOURCE,
            role: "signal",
            content: r#"{"format":2,"parts":[],"metadata":{"signal":{"id":"signal-1"}}}"#,
            created_at: Some("2026-12-13T12:00:00Z"),
        };
        let prior = json!({
            "id": "signal-1",
            "role": "assistant",
            "threadId": "different-thread",
            "resourceId": RESOURCE,
            "content": {"text": "prior"}
        });
        let result = append_turn_in(&mut transaction, &[message], Some(&prior)).await;
        assert!(matches!(result, Err(MemoryError::MessageScope)));
        transaction.rollback().await?;

        assert_eq!(notification_count(&pool).await?, 0);
        let message_count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE id = 'signal-1'")
                .fetch_one(&pool)
                .await?;
        assert_eq!(message_count, 0);
        let after: String = sqlx::query_scalar(
            r#"SELECT to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS.US')
               FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#,
        )
        .bind(THREAD)
        .bind(RESOURCE)
        .fetch_one(&pool)
        .await?;
        assert_eq!(after, before);
        Ok(())
    })
    .await
}
