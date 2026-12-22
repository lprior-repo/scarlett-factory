use super::*;
use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;
use replay_db_rs::{ReplayDb, ToolPaths};

fn event(delivery_id: &str) -> ParsedGitLabWebhook {
    ParsedGitLabWebhook {
        event: "Merge Request Hook".to_owned(),
        delivery_id: delivery_id.to_owned(),
        instance_host: Some("gitlab.example".to_owned()),
        payload: json!({
            "project": {"id": 99, "path_with_namespace": "octo/repo"},
            "object_attributes": {"iid": 7, "action": "update", "oldrev": "before"},
            "user": {"username": "alice"}
        }),
    }
}

fn pending_event(delivery_id: &str) -> ParsedGitLabWebhook {
    ParsedGitLabWebhook {
        event: "Merge Request Hook".to_owned(),
        delivery_id: delivery_id.to_owned(),
        instance_host: Some("gitlab.example".to_owned()),
        payload: json!({
            "project": {"id": 99, "path_with_namespace": "octo/repo"},
            "object_attributes": {"iid": 7, "action": "update"},
            "user": {"username": "alice"}
        }),
    }
}

async fn seed(pool: &sqlx::PgPool) -> sqlx::Result<()> {
    sqlx::raw_sql(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, "createdAt", "updatedAt")
           VALUES ('replay-thread', 'replay-thread', 'Replay', now(), now());
           INSERT INTO source_control_sessions
             (id, session_id, project_repository_id, org_id, user_id, branch, base_branch, created_at, updated_at)
           VALUES (gen_random_uuid(), 'replay-thread', 'repository', 'local', 'owner', 'work', 'main', now(), now());
           INSERT INTO integration_subscriptions
             (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at)
           VALUES (gen_random_uuid(), 'gitlab', 'local', 'change-request:gitlab:gitlab.example:99:7',
             'replay-thread', 'replay-thread', 'replay-thread', 'open',
             '{"host":"gitlab.example","projectId":99,"projectPath":"octo/repo","projectRepositoryId":"repository",
               "installationExternalId":"direct","changeRequestId":7,"ownerId":"owner","source":"test"}',
             now(), now());"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn delivered(pool: &sqlx::PgPool) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        r#"SELECT "sourceId" FROM scarlett_notifications
           WHERE "threadId"='replay-thread' AND status='delivered' AND "deliveredSignalId" IS NOT NULL
           ORDER BY "sourceId""#,
    )
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn gitlab_notification_delivery_is_not_replayed_after_completion()
-> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    seed(&storage.pool).await?;
    let first = event("first-delivery");
    dispatch(&storage, &first).await?;
    assert_eq!(delivered(&storage.pool).await?, ["first-delivery"]);

    sqlx::query("DELETE FROM public.gitlab_notification_deliveries WHERE delivery_id='first-delivery'")
        .execute(&storage.pool)
        .await?;
    let restarted = storage_at(&db.url());
    dispatch(&restarted, &first).await?;
    assert_eq!(delivered(&restarted.pool).await?, ["first-delivery"]);

    sqlx::query(r#"DELETE FROM scarlett_notifications WHERE "sourceId"='first-delivery'"#)
        .execute(&restarted.pool)
        .await?;
    dispatch(&restarted, &first).await?;
    dispatch(&restarted, &event("second-delivery")).await?;
    assert_eq!(delivered(&restarted.pool).await?, ["second-delivery"]);
    let signals: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_messages WHERE thread_id='replay-thread' AND role='signal'",
    )
    .fetch_one(&restarted.pool)
    .await?;
    assert_eq!(signals, 2);
    Ok(())
}

#[tokio::test]
async fn concurrent_gitlab_duplicate_delivery_is_claimed_once()
-> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    seed(&storage.pool).await?;
    let left = storage_at(&db.url());
    let right = storage_at(&db.url());
    let duplicate = event("concurrent-delivery");
    let (left_result, right_result) = tokio::join!(
        dispatch(&left, &duplicate),
        dispatch(&right, &duplicate),
    );
    left_result?;
    right_result?;

    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.gitlab_notification_deliveries WHERE delivery_id='concurrent-delivery'",
    )
    .fetch_one(&storage.pool)
    .await?;
    let notifications: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_notifications WHERE \"threadId\"='replay-thread' AND source='gitlab'",
    )
    .fetch_one(&storage.pool)
    .await?;
    let signals: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_messages WHERE thread_id='replay-thread' AND role='signal'",
    )
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(receipts, 1);
    assert_eq!(notifications, 1);
    assert_eq!(signals, 1);
    Ok(())
}

#[tokio::test]
async fn coalesced_gitlab_events_retain_each_delivery_identity()
-> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    seed(&storage.pool).await?;
    for delivery_id in ["coalesced-first", "coalesced-middle", "coalesced-last"] {
        dispatch(&storage, &pending_event(delivery_id)).await?;
    }

    let identities: Vec<String> = sqlx::query_scalar(
        "SELECT delivery_id FROM public.gitlab_notification_deliveries ORDER BY delivery_id",
    )
    .fetch_all(&storage.pool)
    .await?;
    let notification: (String, String, i32, i64) = sqlx::query_as(
        r#"SELECT "sourceId", metadata->>'deliveryId', "coalescedCount", count(*) OVER ()
           FROM scarlett_notifications WHERE "threadId"='replay-thread' AND source='gitlab'"#,
    )
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(identities, ["coalesced-first", "coalesced-last", "coalesced-middle"]);
    assert_eq!(notification, ("coalesced-first".to_owned(), "coalesced-last".to_owned(), 3, 1));
    dispatch(&storage, &pending_event("coalesced-middle")).await?;
    let after_replay: (i64, i32) = sqlx::query_as(
        r#"SELECT count(*), max("coalescedCount") FROM scarlett_notifications
           WHERE "threadId"='replay-thread' AND source='gitlab'"#,
    )
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(after_replay, (1, 3));
    Ok(())
}

#[tokio::test]
async fn populated_legacy_gitlab_receipts_backfill_once()
-> Result<(), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    seed(&storage.pool).await?;
    for delivery_id in ["legacy-first", "legacy-middle", "legacy-last"] {
        dispatch(&storage, &pending_event(delivery_id)).await?;
    }
    sqlx::query(
        "UPDATE scarlett_notifications SET status='delivered' WHERE \"threadId\"='replay-thread' AND source='gitlab'",
    )
    .execute(&storage.pool)
    .await?;
    sqlx::query("DELETE FROM public.gitlab_notification_deliveries")
        .execute(&storage.pool)
        .await?;
    sqlx::query("DELETE FROM public.gitlab_notification_delivery_backfill")
        .execute(&storage.pool)
        .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/gitlab-notification-deliveries.sql"))
        .execute(&storage.pool)
        .await?;

    let recovered: Vec<String> = sqlx::query_scalar(
        "SELECT delivery_id FROM public.gitlab_notification_deliveries ORDER BY delivery_id",
    )
    .fetch_all(&storage.pool)
    .await?;
    assert_eq!(recovered, ["legacy-first", "legacy-last"]);

    sqlx::query(
        r#"UPDATE scarlett_notifications SET metadata=jsonb_set(metadata, '{deliveryId}', '"late-legacy"')
           WHERE "threadId"='replay-thread' AND source='gitlab'"#,
    )
    .execute(&storage.pool)
    .await?;
    sqlx::raw_sql(include_str!("../../../../migrations/gitlab-notification-deliveries.sql"))
        .execute(&storage.pool)
        .await?;
    let after_restart: Vec<String> = sqlx::query_scalar(
        "SELECT delivery_id FROM public.gitlab_notification_deliveries ORDER BY delivery_id",
    )
    .fetch_all(&storage.pool)
    .await?;
    assert_eq!(after_restart, recovered);

    dispatch(&storage, &pending_event("legacy-last")).await?;
    let notification_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_notifications WHERE \"threadId\"='replay-thread' AND source='gitlab'",
    )
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(notification_count, 1);
    Ok(())
}
