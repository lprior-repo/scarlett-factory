use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);

async fn post(router: &Router, path: &str, body: Value) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn create_project(router: &Router, name: &str) -> Result<String, Box<dyn Error>> {
    let response = post(router, "/web/factory/projects", json!({"name": name})).await?;
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let payload: Value = serde_json::from_slice(&bytes)?;
    Ok(payload["project"]["id"]
        .as_str()
        .ok_or("project ID missing")?
        .to_owned())
}

async fn mounted(name: &str) -> Result<(Router, PgPool, ReplayDb, String), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(pool.clone(), shutdown_rx),
    );
    let project = create_project(&router, name).await?;
    Ok((router, pool, db, project))
}

async fn rows(pool: &PgPool, table: &str) -> Result<i64, Box<dyn Error>> {
    let rows: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
        .fetch_one(pool)
        .await?;
    Ok(rows)
}

async fn assert_rolled_back(pool: &PgPool) -> Result<(), Box<dyn Error>> {
    for table in [
        "factory_work_items",
        "factory_board_items",
        "factory_work_item_sources",
        "factory_rule_ingress",
        "factory_rule_evaluations",
    ] {
        assert_eq!(
            rows(pool, table).await?,
            0,
            "{table} survived a rolled-back creation"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_create_selects_ordered_board_and_rule_for_overlapping_routes()
-> Result<(), Box<dyn Error>> {
    let (router, pool, _db, project) = mounted("create-intake-order-overlap").await?;
    crate::units::factory_intake_bootstrap::ensure(&pool, "local", &project).await?;

    sqlx::query(
        r#"INSERT INTO factory_boards
           (id, org_id, factory_project_id, board_key, name, description, position, revision,
            created_by, created_at, updated_by, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'alpha', 'Alpha', NULL, 1, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_board_phases
           (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, next_phases)
         VALUES (gen_random_uuid(), 'local', $1, 'alpha', 'intake', 0, 'Intake', 'resting', '[]'::jsonb),
                (gen_random_uuid(), 'local', $1, 'alpha', 'done', 1, 'Done', 'terminal', '[]'::jsonb)"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        "DELETE FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_intake_routes
           (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key,
            phase_key, on_events, join_closed_issue, opened_files_pull_requests,
            outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at,
            updated_by, updated_at)
         VALUES ('11111111-1111-4111-8111-111111111111', 'local', $1, 'Work route', TRUE, 0, NULL,
            'work', 'intake', '["work_item.created"]'::jsonb, FALSE, TRUE, FALSE, NULL, 1,
            'local', now(), 'local', now()),
                ('22222222-2222-4222-8222-222222222222', 'local', $1, 'Alpha route', TRUE, 1, NULL,
            'alpha', 'intake', '["work_item.created"]'::jsonb, FALSE, TRUE, FALSE, NULL, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE factory_intake_route_locks SET intake_order = '["alpha","work"]'::jsonb,
             intake_order_origin = 'explicit', intake_evaluator = 'intake-order'
         WHERE org_id = 'local' AND factory_project_id = $1"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;

    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title": "Overlapping issue"}),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let placement: (String, Option<String>) = sqlx::query_as(
        r#"SELECT board.board, board.metadata->>'intakeRouteId'
         FROM factory_board_items board JOIN factory_work_items item
           ON item.id::text = board.work_item_id AND item.org_id = board.org_id
          AND item.factory_project_id = board.factory_project_id
         WHERE board.org_id = 'local' AND board.factory_project_id = $1
           AND item.title = 'Overlapping issue'"#,
    )
    .bind(&project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        placement,
        (
            "alpha".to_owned(),
            Some("22222222-2222-4222-8222-222222222222".to_owned())
        )
    );

    sqlx::query(
        r#"UPDATE factory_intake_route_locks SET intake_evaluator = 'route-list'
         WHERE org_id = 'local' AND factory_project_id = $1"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title": "Overlapping issue via route list"}),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let placement: (String, Option<String>) = sqlx::query_as(
        r#"SELECT board.board, board.metadata->>'intakeRouteId'
         FROM factory_board_items board JOIN factory_work_items item
           ON item.id::text = board.work_item_id AND item.org_id = board.org_id
          AND item.factory_project_id = board.factory_project_id
         WHERE board.org_id = 'local' AND board.factory_project_id = $1
           AND item.title = 'Overlapping issue via route list'"#,
    )
    .bind(&project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        placement,
        (
            "work".to_owned(),
            Some("11111111-1111-4111-8111-111111111111".to_owned())
        )
    );
    Ok(())
}

#[tokio::test]
async fn mounted_create_rolls_back_filing_when_board_version_bump_fails()
-> Result<(), Box<dyn Error>> {
    // Given: a mounted factory whose board-version write fails after the card is filed.
    let (router, pool, _db, project) = mounted("bump-rollback").await?;
    sqlx::query(
        "CREATE FUNCTION scarlett_fail_board_bump() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'board version bump unavailable'; END $$ LANGUAGE plpgsql",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER fail_board_bump BEFORE INSERT OR UPDATE ON factory_board_versions \
         FOR EACH ROW EXECUTE FUNCTION scarlett_fail_board_bump()",
    )
    .execute(&pool)
    .await?;
    let versions_before: i64 = rows(&pool, "factory_board_versions").await?;

    // When: the mounted create route files the card and the bump fails before responding.
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title": "Rollback card", "board": "work"}),
    )
    .await?;

    // Then: the request fails and nothing durable survives.
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_rolled_back(&pool).await?;
    assert_eq!(
        rows(&pool, "factory_board_versions").await?,
        versions_before,
        "board version changed despite the failed bump"
    );
    Ok(())
}

#[tokio::test]
async fn mounted_create_rolls_back_filing_when_intake_route_stamping_fails()
-> Result<(), Box<dyn Error>> {
    // Given: a project whose intake route files new cards on 'work', and a trigger
    // that makes the intake-route stamping update fail.
    let (router, pool, _db, project) = mounted("stamp-rollback").await?;
    sqlx::query(
        "INSERT INTO factory_intake_routes \
           (id, org_id, factory_project_id, name, enabled, \"position\", when_condition, \
            board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests, \
            outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at, \
            updated_by, updated_at) \
         VALUES (gen_random_uuid(), 'local', $1, 'Stamp failure route', TRUE, 99, NULL, \
            'work', 'intake', '[\"work_item.opened\"]'::jsonb, FALSE, TRUE, FALSE, NULL, 1, \
            'factory', date_trunc('milliseconds', clock_timestamp()), \
            'factory', date_trunc('milliseconds', clock_timestamp()))",
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE FUNCTION scarlett_fail_intake_stamp() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'intake stamp unavailable'; END $$ LANGUAGE plpgsql",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER fail_intake_stamp BEFORE UPDATE ON factory_board_items \
         FOR EACH ROW EXECUTE FUNCTION scarlett_fail_intake_stamp()",
    )
    .execute(&pool)
    .await?;

    // When: the mounted create route files the card implicitly and the stamping update fails.
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title": "Stamp rollback card"}),
    )
    .await?;

    // Then: the request fails and the filed card leaves nothing durable.
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_rolled_back(&pool).await?;
    Ok(())
}

#[tokio::test]
async fn mounted_create_commits_filing_and_bump_when_nothing_fails() -> Result<(), Box<dyn Error>> {
    // Given: a mounted factory without injected failures.
    let (router, pool, _db, project) = mounted("create-committed").await?;

    // When: the mounted create route files the card on board 'work'.
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title": "Committed card", "board": "work"}),
    )
    .await?;

    // Then: the card is durable and visible in the response.
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let payload: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(payload["workItem"]["title"], json!("Committed card"));
    assert_eq!(payload["workItem"]["factoryProjectId"], json!(project));
    assert_eq!(rows(&pool, "factory_work_items").await?, 1);
    assert_eq!(rows(&pool, "factory_board_items").await?, 1);
    Ok(())
}
