use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::Value;
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt;

use crate::units::{self, agent_controller::test_support::storage_at};

const PROJECT: &str = "74000000-0000-4000-8000-000000000001";
const CARD: &str = "74000000-0000-4000-8000-000000000002";
const CHILD: &str = "74000000-0000-4000-8000-000000000003";
const OLDER_ONLY: &str = "74000000-0000-4000-8000-000000000005";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn fixture() -> TestResult<(ReplayDb, Router, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    db.apply(
        "CREATE TABLE work_items (
            id uuid PRIMARY KEY, org_id text, factory_project_id text, board text, title text,
            revision int, stages jsonb, stage_history jsonb, sessions jsonb, metadata jsonb,
            external_source jsonb, created_by text, created_at timestamptz, updated_at timestamptz
         );
         INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ('74000000-0000-4000-8000-000000000001', 'local', 'local', 'Fixture', now(), now());
         INSERT INTO work_items VALUES
         ('74000000-0000-4000-8000-000000000002', 'local', '74000000-0000-4000-8000-000000000001',
          NULL, 'Card', 3, '[]', '[]', '{}', NULL, NULL, 'local', now(), now()),
         ('74000000-0000-4000-8000-000000000003', 'local', '74000000-0000-4000-8000-000000000001',
          NULL, 'Child', 2, '[]', '[]', '{}', NULL, NULL, 'local', now(), now());",
    )
    .await?;
    assert_eq!(
        units::complete_older_split(&pool, &units::SplitWindow::default()).await?,
        2
    );
    db.apply(
        "INSERT INTO work_items
          SELECT '74000000-0000-4000-8000-000000000005', org_id, factory_project_id, 'review',
                 'Legacy only', 3, '[\"review\"]', '[]', '{}', NULL, NULL, 'local', now(), now()
          FROM work_items WHERE id = '74000000-0000-4000-8000-000000000002';
         UPDATE factory_board_items SET parent_board_item_id = '74000000-0000-4000-8000-000000000002'
          WHERE id = '74000000-0000-4000-8000-000000000003';
         INSERT INTO factory_work_item_subscriptions
          (id, org_id, factory_project_id, work_item_id, session_id, thread_id, resource_id, user_id, reason, created_at)
         VALUES ('74000000-0000-4000-8000-000000000008', 'local',
          '74000000-0000-4000-8000-000000000001', '74000000-0000-4000-8000-000000000002',
          'session', 'thread', 'resource', 'local', 'manual', now());
         INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at)
         VALUES ('74000000-0000-4000-8000-000000000009', 'local',
          '74000000-0000-4000-8000-000000000001', 'before-delete', now())
         ON CONFLICT (org_id, factory_project_id) DO UPDATE
         SET version = EXCLUDED.version, updated_at = EXCLUDED.updated_at;",
    )
    .await?;
    let router = crate::units::test_app(storage);
    Ok((db, router, pool))
}

async fn delete(router: &Router, card: &str) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::DELETE)
        .uri(format!("/web/factory/work-items/{card}"))
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .body(Body::empty())?;
    let response = timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??;
    let status = response.status();
    let payload = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
    Ok((status, payload))
}

#[tokio::test]
async fn mounted_delete_uses_only_normalized_cards_and_cleans_normalized_state() -> TestResult {
    let (db, router, pool) = fixture().await?;
    let work_id: String =
        sqlx::query_scalar("SELECT work_item_id FROM factory_board_items WHERE id = $1::uuid")
            .bind(CARD)
            .fetch_one(&pool)
            .await?;
    let child_changed_before: String =
        sqlx::query_scalar("SELECT changed_at::text FROM factory_board_items WHERE id = $1::uuid")
            .bind(CHILD)
            .fetch_one(&pool)
            .await?;
    let version_before: String = sqlx::query_scalar(
        "SELECT version FROM factory_board_versions WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;

    let mut older_lock = pool.begin().await?;
    sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *older_lock)
        .await?;

    let (status, payload) = delete(&router, CARD).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["ok"], true);

    let tombstone: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_item_tombstones WHERE id = $1::uuid AND org_id = 'local' AND factory_project_id = $2)",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    let card_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_board_items WHERE id = $1::uuid)")
            .bind(CARD)
            .fetch_one(&pool)
            .await?;
    let work_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_work_items WHERE id = $1::uuid)")
            .bind(work_id)
            .fetch_one(&pool)
            .await?;
    let subscription_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_work_item_subscriptions WHERE org_id = 'local' AND work_item_id = $1)",
    )
    .bind(CARD)
    .fetch_one(&pool)
    .await?;
    let child_parent: Option<String> = sqlx::query_scalar(
        "SELECT parent_board_item_id FROM factory_board_items WHERE id = $1::uuid",
    )
    .bind(CHILD)
    .fetch_one(&pool)
    .await?;
    let child_changed_after: String =
        sqlx::query_scalar("SELECT changed_at::text FROM factory_board_items WHERE id = $1::uuid")
            .bind(CHILD)
            .fetch_one(&pool)
            .await?;
    let version_after: String = sqlx::query_scalar(
        "SELECT version FROM factory_board_versions WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert!(tombstone);
    assert!(!card_exists);
    assert!(!work_exists);
    assert!(!subscription_exists);
    assert_eq!(child_parent, None);
    assert_ne!(child_changed_after, child_changed_before);
    assert_ne!(version_after, version_before);

    let (status, payload) = delete(&router, OLDER_ONLY).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(payload["error"], "Work item not found");
    let older_tombstone: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_item_tombstones WHERE id = $1::uuid)",
    )
    .bind(OLDER_ONLY)
    .fetch_one(&pool)
    .await?;
    assert!(!older_tombstone);

    older_lock.rollback().await?;
    let older_card_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM work_items WHERE org_id = 'local' AND id = $1::uuid)",
    )
    .bind(OLDER_ONLY)
    .fetch_one(&pool)
    .await?;
    assert!(older_card_exists);
    drop(db);
    Ok(())
}

#[tokio::test]
async fn mounted_delete_removes_a_card_whose_work_row_is_missing() -> TestResult {
    let (db, router, pool) = fixture().await?;
    let orphan: &str = "74000000-0000-4000-8000-000000000006";
    db.apply(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, \
             stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ('74000000-0000-4000-8000-000000000006', 'local', '74000000-0000-4000-8000-000000000001', \
             '74000000-0000-4000-8000-000000000016', 'work', '[\"intake\"]', '[]', '{}', NULL, 4, 'local', \
             now(), now(), now())",
    )
    .await?;
    let (status, payload) = delete(&router, orphan).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["ok"], true);
    let card_exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_board_items WHERE id = $1::uuid)")
            .bind(orphan)
            .fetch_one(&pool)
            .await?;
    assert!(!card_exists);
    let tombstone_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_item_tombstones WHERE id = $1::uuid AND org_id = 'local' AND factory_project_id = $2)",
    )
    .bind(orphan)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert!(tombstone_exists);
    drop(db);
    Ok(())
}

#[tokio::test]
async fn mounted_delete_rolls_back_when_audit_insert_fails_and_retries_once() -> TestResult {
    let (db, router, pool) = fixture().await?;
    db.apply(
        "CREATE FUNCTION reject_work_item_delete_audit() RETURNS trigger \
         LANGUAGE plpgsql AS $$ BEGIN \
             IF NEW.action = 'factory.work_item.deleted' THEN \
                 RAISE EXCEPTION 'injected work-item delete audit failure'; \
             END IF; \
             RETURN NEW; \
         END; $$; \
         CREATE TRIGGER reject_work_item_delete_audit \
         BEFORE INSERT ON public.audit_events FOR EACH ROW \
         EXECUTE FUNCTION reject_work_item_delete_audit();",
    )
    .await?;

    let (status, payload) = delete(&router, CARD).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{payload}");
    assert_eq!(payload["error"], "internal_error");
    assert_eq!(
        payload["message"],
        "Could not record work-item deletion audit"
    );

    let card_state: (bool, bool, bool, Option<String>) = sqlx::query_as(
        "SELECT \
            EXISTS (SELECT 1 FROM factory_board_items WHERE id = $1::uuid), \
            EXISTS (SELECT 1 FROM factory_work_items WHERE id = \
                (SELECT work_item_id::uuid FROM factory_board_items WHERE id = $1::uuid)), \
            EXISTS (SELECT 1 FROM factory_work_item_subscriptions \
                WHERE org_id = 'local' AND work_item_id = $1), \
            (SELECT parent_board_item_id::text FROM factory_board_items WHERE id = $2::uuid)",
    )
    .bind(CARD)
    .bind(CHILD)
    .fetch_one(&pool)
    .await?;
    let tombstone_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_item_tombstones WHERE id = $1::uuid)",
    )
    .bind(CARD)
    .fetch_one(&pool)
    .await?;
    let failed_audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.audit_events \
         WHERE org_id = 'local' AND factory_project_id = $1 \
           AND action = 'factory.work_item.deleted'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert!(card_state.0);
    assert!(card_state.1);
    assert!(card_state.2);
    assert_eq!(card_state.3.as_deref(), Some(CARD));
    assert!(!tombstone_exists);
    assert_eq!(failed_audit_count, 0);

    db.apply(
        "DROP TRIGGER reject_work_item_delete_audit ON public.audit_events; \
         DROP FUNCTION reject_work_item_delete_audit();",
    )
    .await?;

    let (status, payload) = delete(&router, CARD).await?;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["ok"], true);
    let audit: (String, String, Value) = sqlx::query_as(
        "SELECT action, factory_project_id, targets FROM public.audit_events \
         WHERE org_id = 'local' AND factory_project_id = $1 \
           AND action = 'factory.work_item.deleted'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit.0, "factory.work_item.deleted");
    assert_eq!(audit.1, PROJECT);
    assert_eq!(audit.2[0]["type"], "work_item");
    assert_eq!(audit.2[0]["id"], CARD);
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.audit_events \
         WHERE org_id = 'local' AND factory_project_id = $1 \
           AND action = 'factory.work_item.deleted'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit_count, 1);

    let (status, payload) = delete(&router, CARD).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{payload}");
    assert_eq!(payload["error"], "Work item not found");
    let audit_count_after_repeat: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.audit_events \
         WHERE org_id = 'local' AND factory_project_id = $1 \
           AND action = 'factory.work_item.deleted'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit_count_after_repeat, 1);
    drop(db);
    Ok(())
}
