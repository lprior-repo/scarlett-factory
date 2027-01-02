use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt;

use crate::units::{self, agent_controller::test_support::storage_at};

const PROJECT: &str = "74000000-0000-4000-8000-000000000001";
const CARD: &str = "74000000-0000-4000-8000-000000000002";
const PARENT: &str = "74000000-0000-4000-8000-000000000003";
const OLDER_ONLY: &str = "74000000-0000-4000-8000-000000000005";
const FOREIGN_CARD: &str = "74000000-0000-4000-8000-000000000006";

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
          NULL, 'Child', 3, '[]', '[]', '{}', NULL, NULL, 'local', now(), now()),
         ('74000000-0000-4000-8000-000000000003', 'local', '74000000-0000-4000-8000-000000000001',
          NULL, 'Parent', 2, '[]', '[]', '{}', NULL, NULL, 'local', now(), now());",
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
          FROM work_items WHERE id = '74000000-0000-4000-8000-000000000002';",
    )
    .await?;
    let router = crate::units::test_app(storage);
    Ok((db, router, pool))
}

async fn edit(
    router: &Router,
    card: &str,
    revision: &str,
    patch: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PATCH)
        .uri(format!("/web/factory/work-items/{card}"))
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-factory-revision", revision)
        .body(Body::from(patch.to_string()))?;
    let response = timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??;
    let status = response.status();
    let payload = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
    Ok((status, payload))
}

async fn state(pool: &PgPool) -> TestResult<(Option<String>, Option<String>, i32, i32)> {
    Ok(sqlx::query_as(
        "SELECT b.board, b.parent_board_item_id, b.revision, w.revision
         FROM factory_board_items b JOIN factory_work_items w
           ON w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id
          AND w.id::text = b.work_item_id
         WHERE b.id = $1::uuid AND b.org_id = 'local' AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn objective_assignment_persists_on_the_board_card() -> TestResult {
    let (_db, router, pool) = fixture().await?;
    let (status, payload) = edit(&router, CARD, "3:1", json!({"metadata":{"objectiveId":"delivery"}})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["workItem"]["metadata"]["objectiveId"], "delivery");
    let objective: Option<String> = sqlx::query_scalar("SELECT metadata->>'objectiveId' FROM factory_board_items WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(CARD).bind(PROJECT).fetch_one(&pool).await?;
    assert_eq!(objective.as_deref(), Some("delivery"));
    Ok(())
}

#[tokio::test]
async fn planning_contract_is_validated_and_persisted() -> TestResult {
    let (_db, router, pool) = fixture().await?;
    let invalid = json!({"metadata":{"objectiveId":"delivery","hypothesis":"   ","keyResultId":"speed","expectedDelta":2}});
    let (status, _) = edit(&router, CARD, "3:1", invalid).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let valid = json!({"metadata":{"objectiveId":"delivery","hypothesis":"Faster checks improve speed","keyResultId":"speed","expectedDelta":2}});
    let (status, _) = edit(&router, CARD, "3:1", valid).await?;
    assert_eq!(status, StatusCode::OK);
    let metadata: Value = sqlx::query_scalar("SELECT metadata FROM factory_board_items WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(CARD).bind(PROJECT).fetch_one(&pool).await?;
    assert_eq!(metadata["keyResultId"], "speed");
    assert_eq!(metadata["expectedDelta"], 2);
    assert_eq!(metadata["hypothesis"], "Faster checks improve speed");
    Ok(())
}

#[tokio::test]
async fn ordinary_patch_uses_normalized_card_and_parent_after_boot() -> TestResult {
    let (db, router, pool) = fixture().await?;
    db.apply(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                    stages, stage_history, sessions, created_by, created_at, updated_at)
         SELECT '74000000-0000-4000-8000-000000000006', 'foreign', factory_project_id,
                '74000000-0000-4000-8000-000000000007', 'work',
                '[]', '[]', '{}', 'foreign', now(), now()
         FROM factory_board_items WHERE id = '74000000-0000-4000-8000-000000000002';",
    )
    .await?;
    let mut guard = pool.begin().await?;
    sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *guard)
        .await?;
    let work: String =
        sqlx::query_scalar("SELECT work_item_id FROM factory_board_items WHERE id = $1::uuid")
            .bind(CARD)
            .fetch_one(&pool)
            .await?;
    assert_ne!(work, CARD);
    for id in [OLDER_ONLY, work.as_str(), FOREIGN_CARD] {
        let (status, payload) = edit(&router, id, "3:1", json!({"title":"must not write"})).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(payload["error"], "Work item not found");
    }
    let (status, payload) =
        edit(&router, CARD, "3:1", json!({"parentWorkItemId":OLDER_ONLY})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(payload["error"], "invalid_work_item_relation");
    assert_eq!(
        payload["message"],
        "Related work item not found in this project."
    );
    assert_eq!(state(&pool).await?, (None, None, 3, 1));

    let (status, payload) = edit(
        &router,
        CARD,
        "3:1",
        json!({"board":"work","stages":["intake"],"parentWorkItemId":PARENT}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let card = &payload["workItem"];
    assert_eq!(card["id"], CARD);
    assert_eq!(card["workItem"]["id"], work);
    assert_eq!(card["parentWorkItemId"], PARENT);
    assert_eq!(card["stages"], json!(["intake"]));
    assert_eq!(
        state(&pool).await?,
        (Some("work".into()), Some(PARENT.into()), 4, 1)
    );
    let (status, payload) = edit(
        &router,
        CARD,
        "3:0",
        json!({"board":"missing","stages":["bad"],"parentWorkItemId":OLDER_ONLY}),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(payload["error"], "board_already_assigned");
    let copied: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM factory_board_items WHERE id = $1::uuid)")
            .bind(OLDER_ONLY)
            .fetch_one(&pool)
            .await?;
    assert!(!copied);
    guard.rollback().await?;
    let older_title: String =
        sqlx::query_scalar("SELECT title FROM work_items WHERE id = $1::uuid")
            .bind(OLDER_ONLY)
            .fetch_one(&pool)
            .await?;
    assert_eq!(older_title, "Legacy only");
    Ok(())
}

#[tokio::test]
async fn ordinary_patch_projects_closed_review_without_consulting_older_placements() -> TestResult {
    let (db, router, pool) = fixture().await?;
    db.apply(
        "UPDATE factory_board_items SET board = 'review', stages = '[\"done\"]',
                stage_history = '[{\"stage\":\"review\"}]'
          WHERE id = '74000000-0000-4000-8000-000000000002';",
    )
    .await?;
    let mut guard = pool.begin().await?;
    sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *guard)
        .await?;
    let (status, payload) = edit(&router, CARD, "3:1", json!({"metadata":{"owned":true}})).await?;
    assert_eq!(status, StatusCode::OK);
    let card = &payload["workItem"];
    assert_eq!(card["board"], "work");
    assert_eq!(card["stages"], json!(["done"]));
    assert_eq!(card["stageHistory"][0]["stage"], "pr-review");
    assert_eq!(card["metadata"]["owned"], true);
    assert_eq!(state(&pool).await?, (Some("work".into()), None, 4, 1));
    guard.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn mounted_patch_bump_failure_returns_500_without_mutating_then_retry_succeeds() -> TestResult
{
    let (_db, router, pool) = fixture().await?;
    sqlx::query(
        "CREATE FUNCTION scarlett_fail_patch_board_bump() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'board version bump unavailable'; END $$ LANGUAGE plpgsql",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER fail_patch_board_bump BEFORE INSERT OR UPDATE ON factory_board_versions \
         FOR EACH ROW EXECUTE FUNCTION scarlett_fail_patch_board_bump()",
    )
    .execute(&pool)
    .await?;
    let before: (String, i32, i32, String, i64) = sqlx::query_as(
        "SELECT w.title, b.revision, w.revision,
                (SELECT v.version FROM factory_board_versions v
                 WHERE v.org_id = b.org_id AND v.factory_project_id = b.factory_project_id),
                (SELECT count(*) FROM audit_events a
                 WHERE a.org_id = b.org_id AND a.factory_project_id = b.factory_project_id
                   AND a.action = 'factory.work_item.updated')
         FROM factory_board_items b
         JOIN factory_work_items w ON w.id::text = b.work_item_id
         WHERE b.id = $1::uuid AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;

    let (status, payload) = edit(&router, CARD, "3:1", json!({"title":"Failed patch"})).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(payload["error"], "Internal Server Error");
    let after_failure: (String, i32, i32, String, i64) = sqlx::query_as(
        "SELECT w.title, b.revision, w.revision,
                (SELECT v.version FROM factory_board_versions v
                 WHERE v.org_id = b.org_id AND v.factory_project_id = b.factory_project_id),
                (SELECT count(*) FROM audit_events a
                 WHERE a.org_id = b.org_id AND a.factory_project_id = b.factory_project_id
                   AND a.action = 'factory.work_item.updated')
         FROM factory_board_items b
         JOIN factory_work_items w ON w.id::text = b.work_item_id
         WHERE b.id = $1::uuid AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_failure, before);

    let audit_rows_after_failure: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events
         WHERE org_id = 'local' AND factory_project_id = $1
           AND action = 'factory.work_item.updated'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit_rows_after_failure, before.4);

    sqlx::query("DROP TRIGGER fail_patch_board_bump ON factory_board_versions")
        .execute(&pool)
        .await?;
    sqlx::query("DROP FUNCTION scarlett_fail_patch_board_bump()")
        .execute(&pool)
        .await?;
    let (status, payload) = edit(&router, CARD, "3:1", json!({"title":"Retried patch"})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["workItem"]["title"], "Retried patch");
    let after_retry: (String, i32, i32, String, i64) = sqlx::query_as(
        "SELECT w.title, b.revision, w.revision,
                (SELECT v.version FROM factory_board_versions v
                 WHERE v.org_id = b.org_id AND v.factory_project_id = b.factory_project_id),
                (SELECT count(*) FROM audit_events a
                 WHERE a.org_id = b.org_id AND a.factory_project_id = b.factory_project_id
                   AND a.action = 'factory.work_item.updated')
         FROM factory_board_items b
         JOIN factory_work_items w ON w.id::text = b.work_item_id
         WHERE b.id = $1::uuid AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_retry.0, "Retried patch");
    assert_eq!((after_retry.1, after_retry.2), (4, 2));
    assert_ne!(after_retry.3, before.3);
    assert_eq!(after_retry.4, before.4 + 1);
    let metadata: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata FROM audit_events
         WHERE org_id = 'local' AND factory_project_id = $1
           AND action = 'factory.work_item.updated'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(metadata["fields"], json!(["title"]));
    Ok(())
}

#[tokio::test]
async fn mounted_patch_audit_failure_rolls_back_mutation_and_retry_records_audit() -> TestResult {
    let (_db, router, pool) = fixture().await?;
    sqlx::query(
        "CREATE FUNCTION scarlett_fail_patch_audit() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'audit write unavailable'; END $$ LANGUAGE plpgsql",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER fail_patch_audit BEFORE INSERT ON audit_events \
         FOR EACH ROW EXECUTE FUNCTION scarlett_fail_patch_audit()",
    )
    .execute(&pool)
    .await?;
    let before = state(&pool).await?;
    let title_before: String = sqlx::query_scalar(
        "SELECT w.title FROM factory_work_items w
         JOIN factory_board_items b ON b.work_item_id = w.id::text
         WHERE b.id::text = $1 AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;

    let (status, payload) = edit(&router, CARD, "3:1", json!({"title":"Audit fails"})).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(payload["error"], "Internal Server Error");
    assert_eq!(state(&pool).await?, before);
    let title_after_failure: String = sqlx::query_scalar(
        "SELECT w.title FROM factory_work_items w
         JOIN factory_board_items b ON b.work_item_id = w.id::text
         WHERE b.id::text = $1 AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(title_after_failure, title_before);
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE org_id = 'local' AND factory_project_id = $1 \
         AND action = 'factory.work_item.updated'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit_count, 0);

    sqlx::query("DROP TRIGGER fail_patch_audit ON audit_events")
        .execute(&pool)
        .await?;
    sqlx::query("DROP FUNCTION scarlett_fail_patch_audit()")
        .execute(&pool)
        .await?;
    let (status, payload) = edit(&router, CARD, "3:1", json!({"title":"Audited retry"})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["workItem"]["title"], "Audited retry");
    let (board, parent, card_revision, work_revision) = state(&pool).await?;
    assert_eq!(
        (board, parent, card_revision, work_revision),
        (None, None, 4, 2)
    );
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE org_id = 'local' AND factory_project_id = $1 \
         AND action = 'factory.work_item.updated'",
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit_count, 1);
    Ok(())
}

#[tokio::test]
async fn ordinary_patch_competing_errors_keep_native_precedence() -> TestResult {
    let (_db, router, pool) = fixture().await?;
    for (input, revision, status, code) in [
        (
            json!({"board":"missing","stages":["intake"],"parentWorkItemId":OLDER_ONLY}),
            "0:0",
            StatusCode::BAD_REQUEST,
            "board_not_installed",
        ),
        (
            json!({"board":"work","stages":["nonexistent"],"parentWorkItemId":OLDER_ONLY}),
            "0:0",
            StatusCode::BAD_REQUEST,
            "invalid_board_migration_phase",
        ),
        (
            json!({"stages":["intake"],"parentWorkItemId":OLDER_ONLY}),
            "3:0",
            StatusCode::CONFLICT,
            "work_item_update_conflict",
        ),
        (
            json!({"stages":["intake"],"parentWorkItemId":OLDER_ONLY}),
            "3:1",
            StatusCode::CONFLICT,
            "governed_transition_required",
        ),
    ] {
        let (actual, payload) = edit(&router, CARD, revision, input).await?;
        assert_eq!(actual, status);
        assert_eq!(payload["error"], code);
    }
    assert_eq!(state(&pool).await?, (None, None, 3, 1));
    Ok(())
}
