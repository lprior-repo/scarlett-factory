use std::error::Error;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const CONCURRENT_CHILD: &str = "SCARLETT_CONCURRENT_CREATE_CHILD";
const CONCURRENT_URL: &str = "SCARLETT_CONCURRENT_CREATE_URL";
const CONCURRENT_PROJECT: &str = "SCARLETT_CONCURRENT_CREATE_PROJECT";
const CONCURRENT_TITLE: &str = "SCARLETT_CONCURRENT_CREATE_TITLE";
const BARRIER_CLASS: i32 = 1465;
const BARRIER_OBJECT: i32 = 1466;

async fn get(router: &Router, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn post(router: &Router, path: &str, body: Value) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header("origin", "http://localhost")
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
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let router = crate::units::test_app(storage);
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
    crate::units::intake_bootstrap::ensure(&pool, "local", &project).await?;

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
        r#"INSERT INTO board_phases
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
async fn mounted_concurrent_creates_get_distinct_card_numbers() -> Result<(), Box<dyn Error>> {
    if std::env::var_os(CONCURRENT_CHILD).is_some() {
        return concurrent_create_child().await;
    }
    let (_router, pool, _db, project) = mounted("create-concurrent").await?;
    let mut barrier = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock($1, $2)")
        .bind(BARRIER_CLASS)
        .bind(BARRIER_OBJECT)
        .execute(&mut *barrier)
        .await?;
    let name = std::thread::current()
        .name()
        .ok_or("test harness thread is unnamed")?
        .to_owned();
    let url = _db.url();
    let mut children = Vec::new();
    for title in ["Concurrent one", "Concurrent two"] {
        children.push(
            tokio::process::Command::new(std::env::current_exe()?)
                .args(["--exact", name.as_str(), "--nocapture"])
                .env(CONCURRENT_CHILD, "yes")
                .env(CONCURRENT_URL, &url)
                .env(CONCURRENT_PROJECT, &project)
                .env(CONCURRENT_TITLE, title)
                .kill_on_drop(true)
                .spawn()?,
        );
    }
    timeout(Duration::from_secs(60), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' \
                 AND classid = $1 AND objid = $2 AND objsubid = 2 AND NOT granted",
            )
            .bind(BARRIER_CLASS)
            .bind(BARRIER_OBJECT)
            .fetch_one(&pool)
            .await?;
            if waiting == 2 {
                return Ok::<(), Box<dyn Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    sqlx::query("SELECT pg_advisory_unlock($1, $2)")
        .bind(BARRIER_CLASS)
        .bind(BARRIER_OBJECT)
        .execute(&mut *barrier)
        .await?;
    drop(barrier);
    for mut child in children {
        let status = child.wait().await?;
        assert!(status.success(), "concurrent create child failed: {status}");
    }
    let numbers: Vec<i32> = sqlx::query_scalar(
        "SELECT (metadata->>'cardNumber')::int FROM factory_board_items \
         WHERE org_id = 'local' AND factory_project_id = $1 ORDER BY 1",
    )
    .bind(&project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(numbers, [1, 2]);
    Ok(())
}

async fn concurrent_create_child() -> Result<(), Box<dyn Error>> {
    let url = std::env::var(CONCURRENT_URL)?;
    let project = std::env::var(CONCURRENT_PROJECT)?;
    let title = std::env::var(CONCURRENT_TITLE)?;
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    let mut barrier = pool.acquire().await?;
    sqlx::query("SELECT pg_advisory_lock_shared($1, $2)")
        .bind(BARRIER_CLASS)
        .bind(BARRIER_OBJECT)
        .execute(&mut *barrier)
        .await?;
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title":title, "board":"work"}),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    sqlx::query("SELECT pg_advisory_unlock_shared($1, $2)")
        .bind(BARRIER_CLASS)
        .bind(BARRIER_OBJECT)
        .execute(&mut *barrier)
        .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_create_retries_serialization_failure_at_commit() -> Result<(), Box<dyn Error>> {
    let (router, pool, _db, project) = mounted("create-commit-retry").await?;
    sqlx::query("CREATE SEQUENCE scarlett_create_commit_attempts")
        .execute(&pool)
        .await?;
    sqlx::query(
        "CREATE FUNCTION scarlett_fail_first_commit() RETURNS trigger AS $$ \
         BEGIN \
         IF nextval('scarlett_create_commit_attempts') = 1 THEN \
         RAISE EXCEPTION 'serialization failure' USING ERRCODE = '40001'; \
         END IF; \
         RETURN NULL; \
         END $$ LANGUAGE plpgsql",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE CONSTRAINT TRIGGER fail_first_create_commit AFTER INSERT ON factory_board_items \
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION scarlett_fail_first_commit()",
    )
    .execute(&pool)
    .await?;
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title":"Commit retry card", "board":"work"}),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(rows(&pool, "factory_work_items").await?, 1);
    assert_eq!(rows(&pool, "factory_board_items").await?, 1);
    let attempts: i64 =
        sqlx::query_scalar("SELECT last_value FROM scarlett_create_commit_attempts")
            .fetch_one(&pool)
            .await?;
    assert_eq!(attempts, 2);
    Ok(())
}

#[tokio::test]
async fn discovered_child_keeps_origin_and_is_unplanned() -> Result<(), Box<dyn Error>> {
    let (router, pool, _db, project) = mounted("discovered-child").await?;
    scarlett_runtime::events::ensure_schema(&pool).await?;
    let parent = post(&router, &format!("/web/factory/projects/{project}/work-items"), json!({"title":"Parent","board":"work"})).await?;
    assert_eq!(parent.status(), StatusCode::OK);
    let parent: Value = serde_json::from_slice(&timeout(REQUEST_LIMIT, to_bytes(parent.into_body(), 64 * 1024)).await??)?;
    let parent_id = parent["workItem"]["id"].as_str().ok_or("missing parent id")?;
    let backlog_tags: (String, String) = sqlx::query_as("SELECT metadata->>'flowItem',metadata->>'planType' FROM factory_board_items WHERE id=$1::uuid")
        .bind(parent_id).fetch_one(&pool).await?;
    assert_eq!(backlog_tags, ("triage".into(), "unplanned".into()));
    let planned = post(&router, &format!("/web/factory/projects/{project}/work-items"), json!({"title":"Planned child","board":"work","parentWorkItemId":parent_id,"metadata":{"flowItem":"feature","planType":"planned"}})).await?;
    assert_eq!(planned.status(), StatusCode::OK);
    sqlx::query("UPDATE factory_board_items SET stage_history=$1 WHERE id=$2::uuid")
        .bind(json!([{"stage":"execute","enteredAt":"2026-12-01T00:00:00Z"}])).bind(parent_id).execute(&pool).await?;
    let child = post(&router, &format!("/web/factory/projects/{project}/work-items"), json!({"title":"Discovered defect","board":"work","parentWorkItemId":parent_id,"metadata":{"flowItem":"defect","planType":"planned"}})).await?;
    assert_eq!(child.status(), StatusCode::OK);
    let rows: Vec<(String, String, String)> = sqlx::query_as("SELECT parent_board_item_id,metadata->>'planType',metadata->>'flowItem' FROM factory_board_items WHERE factory_project_id=$1 AND parent_board_item_id=$2 ORDER BY metadata->>'flowItem'")
        .bind(&project).bind(parent_id).fetch_all(&pool).await?;
    assert_eq!(rows.iter().map(|(origin,plan,flow)| (origin.as_str(),plan.as_str(),flow.as_str())).collect::<Vec<_>>(), vec![(parent_id,"unplanned","defect"),(parent_id,"planned","feature")]);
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

#[tokio::test]
async fn create_accepts_work_and_stored_review_with_active_review_card()
-> Result<(), Box<dyn Error>> {
    let (router, pool, _db, project) = mounted("active-review-create").await?;
    sqlx::query(
        r#"INSERT INTO factory_boards
           (id, org_id, factory_project_id, board_key, name, description, position, revision,
            created_by, created_at, updated_by, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'review', 'Review', NULL, 1, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO board_phases
           (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, next_phases)
         VALUES (gen_random_uuid(), 'local', $1, 'review', 'ready', 0, 'Ready', 'resting', '[]'::jsonb),
                (gen_random_uuid(), 'local', $1, 'review', 'review', 1, 'Reviewing', 'working', '[]'::jsonb),
                (gen_random_uuid(), 'local', $1, 'review', 'done', 2, 'Done', 'terminal', '[]'::jsonb)"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_work_items
           (id, org_id, factory_project_id, title, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'Active Review item', now(), now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_board_items
           (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
            created_by, created_at, updated_at)
         SELECT gen_random_uuid(), 'local', $1, id::text, 'review', '["ready"]', '[]', '{}',
                'local', now(), now() FROM factory_work_items
         WHERE org_id = 'local' AND factory_project_id = $1 AND title = 'Active Review item'"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;

    for (title, board) in [
        ("Work while Review active", "work"),
        ("Review while active", "review"),
    ] {
        let response = post(
            &router,
            &format!("/web/factory/projects/{project}/work-items"),
            json!({"title":title, "board":board}),
        )
        .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        let payload: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(payload["workItem"]["title"], json!(title));
        assert_eq!(payload["workItem"]["board"], json!(board));
        let card_id = payload["workItem"]["id"]
            .as_str()
            .ok_or("card ID missing")?;
        let card_route = format!("/web/factory/projects/{project}/work-items?workItemId={card_id}");
        let response = get(&router, &card_route).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        let fetched: Value = serde_json::from_slice(&bytes)?;
        let cards = fetched["workItems"]
            .as_array()
            .ok_or("work items missing")?;
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["id"], json!(card_id));
        assert_eq!(cards[0]["board"], json!(board));
        if board == "review" {
            assert_eq!(payload["workItem"]["stages"], json!(["ready"]));
            assert_eq!(cards[0]["stages"], json!(["ready"]));
        } else {
            assert_eq!(cards[0]["stages"], json!(["intake"]));
        }
    }
    Ok(())
}

#[tokio::test]
async fn preview_keeps_stored_review_then_work_winners() -> Result<(), Box<dyn Error>> {
    let (router, pool, _db, project) = mounted("preview-review-winner").await?;
    crate::units::intake_bootstrap::ensure(&pool, "local", &project).await?;
    sqlx::query(
        "DELETE FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_boards
           (id, org_id, factory_project_id, board_key, name, description, position, revision,
            created_by, created_at, updated_by, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'review', 'Review', NULL, 1, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO board_phases
           (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, next_phases)
         VALUES (gen_random_uuid(), 'local', $1, 'review', 'ready', 0, 'Ready', 'resting', '[]'::jsonb),
                (gen_random_uuid(), 'local', $1, 'review', 'review', 1, 'Reviewing', 'working', '[]'::jsonb),
                (gen_random_uuid(), 'local', $1, 'review', 'done', 2, 'Done', 'terminal', '[]'::jsonb)"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_work_items
           (id, org_id, factory_project_id, title, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'Preview stored Review', now(), now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_board_items
           (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
            created_by, created_at, updated_at)
         SELECT gen_random_uuid(), 'local', $1, id::text, 'review', '["ready"]', '[]', '{}',
                'local', now(), now() FROM factory_work_items
         WHERE org_id = 'local' AND factory_project_id = $1 AND title = 'Preview stored Review'"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_work_item_sources
           (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
            external_id, key, labels, author, metadata, role, created_at, updated_at)
          SELECT gen_random_uuid(), 'local', $1, id::uuid, 'github', 'github', 'pull-request',
                 'github:acme/repo:pull-request:501', 'acme/repo#501', '[]'::jsonb, 'octocat', '{}'::jsonb, 'origin', now(), now()
         FROM factory_work_items WHERE org_id = 'local' AND factory_project_id = $1
           AND title = 'Preview stored Review'"#,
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
         VALUES (gen_random_uuid(), 'local', $1, 'Route to stored Review', TRUE, 0, NULL,
             'review', 'ready', '["work_item.created"]'::jsonb, FALSE, TRUE, FALSE, NULL, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let item_id: String = sqlx::query_scalar(
        "SELECT b.id::text FROM factory_board_items b JOIN factory_work_items w
         ON w.id::text = b.work_item_id AND w.org_id = b.org_id
         AND w.factory_project_id = b.factory_project_id
         WHERE b.org_id = 'local' AND b.factory_project_id = $1
           AND w.title = 'Preview stored Review'",
    )
    .bind(&project)
    .fetch_one(&pool)
    .await?;

    let preview_path = format!("/web/factory/projects/{project}/intake/test");
    let before = post(&router, &preview_path, json!({"itemId":item_id})).await?;
    assert_eq!(before.status(), StatusCode::OK);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(before.into_body(), 64 * 1024)).await??;
    let before: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(before["placement"]["boardKey"], json!("review"));
    assert_eq!(before["item"]["kind"], json!("card"));
    assert_eq!(before["placement"]["phase"], json!("ready"));
    let current = before["current"].clone();

    sqlx::query(
        r#"UPDATE factory_intake_routes SET position = 1
         WHERE org_id = 'local' AND factory_project_id = $1 AND name = 'Route to stored Review'"#,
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
         VALUES (gen_random_uuid(), 'local', $1, 'Route to Work', TRUE, 0, NULL,
             'work', 'intake', '["work_item.created"]'::jsonb, FALSE, TRUE, FALSE, NULL, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let after = post(&router, &preview_path, json!({"itemId":item_id})).await?;
    assert_eq!(after.status(), StatusCode::OK);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(after.into_body(), 64 * 1024)).await??;
    let after: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(after["placement"]["boardKey"], json!("work"));
    assert_eq!(after["placement"]["phase"], json!("intake"));
    assert_eq!(after["current"], current);
    let response = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title":"Ordinary stored Review remains placeable", "board":"review"}),
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    let created: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(created["workItem"]["board"], json!("review"));
    assert_eq!(created["workItem"]["stages"], json!(["ready"]));
    Ok(())
}
#[tokio::test]
async fn retired_review_preview_uses_pull_request_card_and_rejects_explicit_create()
-> Result<(), Box<dyn Error>> {
    let (router, pool, _db, project) = mounted("retired-review-create").await?;
    sqlx::query(
        r#"INSERT INTO factory_work_items
           (id, org_id, factory_project_id, title, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'Retained legacy review', now(), now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_board_items
           (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions,
            created_by, created_at, updated_at)
         SELECT gen_random_uuid(), 'local', $1, id::text, 'review', '["ready"]', '[]', '{}',
                'local', now(), now() FROM factory_work_items
         WHERE org_id = 'local' AND factory_project_id = $1 AND title = 'Retained legacy review'"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_work_item_sources
           (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type,
            external_id, source_key, url, key, state, labels, author, metadata, role,
            revision, created_at, updated_at)
         SELECT gen_random_uuid(), 'local', $1, id, 'github', 'github', 'pull-request',
                'github:acme/repo:pull-request:44', 'github:acme/repo:pull-request:44',
                'https://github.com/acme/repo/pull/44', 'acme/repo#44', 'open', '[]'::jsonb,
                'octocat', '{"githubPullRequestNumber":44}'::jsonb, 'origin', 1, now(), now()
         FROM factory_work_items WHERE org_id = 'local' AND factory_project_id = $1
           AND title = 'Retained legacy review'"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let item_id: String = sqlx::query_scalar(
        r#"SELECT b.id::text FROM factory_board_items b JOIN factory_work_items w
         ON w.id::text = b.work_item_id AND w.org_id = b.org_id
         AND w.factory_project_id = b.factory_project_id
         WHERE b.org_id = 'local' AND b.factory_project_id = $1
         AND w.title = 'Retained legacy review'"#,
    )
    .bind(&project)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_intake_routes
           (id, org_id, factory_project_id, name, enabled, position, when_condition, board_key,
            phase_key, on_events, join_closed_issue, opened_files_pull_requests,
            outsider_pull_requests_gated, move_to_board_key, revision, created_by, created_at,
            updated_by, updated_at)
         VALUES (gen_random_uuid(), 'local', $1, 'Select retired Review', TRUE, -1, NULL,
            'review', 'review', '["pull_request.opened"]'::jsonb, FALSE, TRUE, FALSE, NULL, 1,
            'local', now(), 'local', now())"#,
    )
    .bind(&project)
    .execute(&pool)
    .await?;
    let card_path = format!("/web/factory/projects/{project}/work-items?workItemId={item_id}");
    let stored = get(&router, &card_path).await?;
    assert_eq!(stored.status(), StatusCode::OK);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(stored.into_body(), 64 * 1024)).await??;
    let stored: Value = serde_json::from_slice(&bytes)?;
    let cards = stored["workItems"].as_array().ok_or("work items missing")?;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["board"], json!("review"));
    assert_eq!(
        cards[0]["workItem"]["sources"][0]["sourceType"],
        json!("pull-request")
    );

    let preview = post(
        &router,
        &format!("/web/factory/projects/{project}/intake/test"),
        json!({"itemId":item_id, "event":{"type":"pull_request.opened", "pullRequestTrusted":true}}),
    )
    .await?;
    assert_eq!(preview.status(), StatusCode::OK);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(preview.into_body(), 64 * 1024)).await??;
    let preview: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(preview["placement"], Value::Null);
    assert_eq!(
        preview["reason"],
        json!("The Review board is not installed, so this placement is unavailable.")
    );
    assert_eq!(preview["current"]["boardKey"], json!("review"));
    assert_eq!(preview["current"]["phase"], json!("ready"));
    assert_eq!(preview["moves"][0]["outcome"], json!("moves"));
    assert_eq!(preview["moves"][0]["to"]["boardKey"], json!("review"));
    assert_eq!(preview["moves"][0]["to"]["phase"], json!("review"));
    let review_trace = preview["boards"]
        .as_array()
        .ok_or("board trace missing")?
        .iter()
        .find(|board| board["boardKey"] == "review")
        .ok_or("Review board trace missing")?;
    assert_eq!(review_trace["rules"][0]["outcome"], json!("took"));
    assert_eq!(rows(&pool, "factory_work_items").await?, 1);
    assert_eq!(rows(&pool, "factory_board_items").await?, 1);
    assert_eq!(rows(&pool, "factory_work_item_sources").await?, 1);

    let created = post(
        &router,
        &format!("/web/factory/projects/{project}/work-items"),
        json!({"title":"Retained legacy review", "board":"review"}),
    )
    .await?;
    assert_eq!(created.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let bytes = timeout(REQUEST_LIMIT, to_bytes(created.into_body(), 64 * 1024)).await??;
    let created: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(created["error"], json!("invalid_board"));
    assert_eq!(rows(&pool, "factory_work_items").await?, 1);
    assert_eq!(rows(&pool, "factory_board_items").await?, 1);
    assert_eq!(rows(&pool, "factory_work_item_sources").await?, 1);
    Ok(())
}
