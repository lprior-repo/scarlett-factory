use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use chrono::{DateTime, Duration, Utc};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const TEMPLATE_ACTION: &str = "merge-template";
const TEMPLATE_WORKFLOW: &str = "agent-builder-template";
const BUILDER_ACTION: &str = "workflow-builder";
const STATUS_ENUM_ISSUE: &str =
    "Invalid option: expected one of \"running\"|\"waiting\"|\"suspended\"|\"success\"|\"failed\"|\"canceled\"|\"pending\"|\"bailed\"|\"tripwire\"|\"paused\"|\"skipped\"";

async fn mounted_router() -> Result<(ReplayDb, Router), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let (_stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    Ok((db, router))
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    raw_request(
        router,
        method,
        path,
        body.is_some(),
        body.map_or_else(String::new, |value| value.to_string()),
    )
    .await
}

async fn raw_request(
    router: &Router,
    method: Method,
    path: &str,
    json_content_type: bool,
    raw_body: String,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost");
    if json_content_type {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder.body(Body::from(raw_body))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed_run(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
    status: &str,
) -> Result<(), Box<dyn Error>> {
    let snapshot = json!({
        "runId": run_id,
        "status": status,
        "timestamp": 0,
        "value": {},
        "context": {}
    });
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, now(), now(), now(), now())",
    )
    .bind(workflow)
    .bind(run_id)
    .bind(snapshot)
    .execute(pool)
    .await?;
    Ok(())
}

async fn stored_status(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<Option<String>, Box<dyn Error>> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT snapshot->>'status' FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(status)
}

async fn run_count(pool: &sqlx::PgPool, workflow: &str) -> Result<i64, Box<dyn Error>> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mastra_workflow_snapshot WHERE workflow_name = $1",
    )
    .bind(workflow)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

#[tokio::test]
async fn create_run_persists_pending_snapshot_and_cancel_persists_canceled()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let run_id = body["runId"].as_str().expect("runId string");
    assert!(!run_id.is_empty());

    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some("pending".to_owned())
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("pending"));
    assert_eq!(body["workflowName"], json!(TEMPLATE_WORKFLOW));
    assert_eq!(body["runId"], json!(run_id));
    assert_eq!(body["suspendedPaths"], json!({}));
    assert_eq!(body["resumeLabels"], json!({}));
    assert_eq!(body["waitingPaths"], json!({}));
    assert_eq!(
        body["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, run_id).await?,
        Some("canceled".to_owned())
    );
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("canceled"));
    Ok(())
}

#[tokio::test]
async fn create_run_accepts_custom_run_id_and_read_back() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run?runId=builder-custom-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("builder-custom-run"));
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "builder-custom-run").await?,
        Some("pending".to_owned())
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/builder-custom-run"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("builder-custom-run"));
    assert_eq!(body["status"], json!("pending"));
    Ok(())
}

#[tokio::test]
async fn create_run_with_existing_run_id_does_not_duplicate_row() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, TEMPLATE_WORKFLOW, "run-dup", "running").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run?runId=run-dup"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("run-dup"));
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "run-dup").await?,
        Some("running".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn duplicate_create_run_query_is_rejected_without_writing() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let created = request(
        &router,
        Method::POST,
        "/api/agent-builder/merge-template/create-run?runId=a&runId=b",
        None,
    )
    .await?;
    assert_eq!(
        created,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"runId","message":"Invalid input: expected string, received array"}]})
        )
    );
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 0);
    Ok(())
}

#[tokio::test]
async fn concurrent_create_run_converges_on_the_same_snapshot() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    const PATH: &str = "/api/agent-builder/merge-template/create-run?runId=shared";
    let (first, second) = tokio::join!(
        request(&router, Method::POST, PATH, None),
        request(&router, Method::POST, PATH, None)
    );
    let expected = (StatusCode::OK, json!({"runId":"shared"}));
    assert_eq!(first?, expected);
    assert_eq!(second?, expected);
    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 1);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "shared")
            .await?
            .as_deref(),
        Some("pending")
    );
    Ok(())
}

#[tokio::test]
async fn builder_accepts_body_identity_and_persists_resource() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let created = request(
        &router,
        Method::POST,
        "/api/agent-builder/workflow-builder/create-run?runId=query",
        Some(json!({"runId":"body+id","resourceId":"resource"})),
    )
    .await?;
    assert_eq!(created, (StatusCode::OK, json!({"runId":"body+id"})));
    let (status, row) = request(
        &router,
        Method::GET,
        "/api/agent-builder/workflow-builder/runs/body+id",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{row}");
    assert_eq!(row["resourceId"], "resource");
    assert_eq!(
        row["serializedStepGraph"][0]["step"]["id"],
        "workflow-discovery"
    );
    assert!(
        stored_status(&pool, BUILDER_ACTION, "query")
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn run_lookup_and_cancel_are_scoped_to_action_workflow() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, BUILDER_ACTION, "run-scope", "running").await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-scope"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-scope/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs/run-scope/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));
    assert_eq!(
        stored_status(&pool, BUILDER_ACTION, "run-scope").await?,
        Some("canceled".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn unknown_action_create_and_cancel_return_action_error() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = request(
        &router,
        Method::POST,
        "/api/agent-builder/no-such-action/create-run",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("Invalid agent-builder action: no-such-action")
    );

    let (status, body) = request(
        &router,
        Method::POST,
        "/api/agent-builder/no-such-action/runs/no-such-run/cancel",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("Invalid agent-builder action: no-such-action")
    );
    Ok(())
}

#[tokio::test]
async fn create_run_rejects_malformed_json_body() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = raw_request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        true,
        "{".to_owned(),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Invalid request body"));
    Ok(())
}

#[tokio::test]
async fn create_run_ignores_empty_and_null_json_bodies() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = raw_request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        true,
        String::new(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let first_run_id = body["runId"].as_str().expect("runId string");
    assert!(!first_run_id.is_empty());

    let (status, body) = raw_request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        true,
        "null".to_owned(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let second_run_id = body["runId"].as_str().expect("runId string");
    assert!(!second_run_id.is_empty());
    assert_ne!(first_run_id, second_run_id);

    assert_eq!(run_count(&pool, TEMPLATE_WORKFLOW).await?, 2);
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, first_run_id).await?,
        Some("pending".to_owned())
    );
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, second_run_id).await?,
        Some("pending".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn cancel_missing_run_returns_not_found() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-missing/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    Ok(())
}

#[tokio::test]
async fn cancel_terminal_run_preserves_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, TEMPLATE_WORKFLOW, "run-terminal", "success").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-terminal/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));
    assert_eq!(
        stored_status(&pool, TEMPLATE_WORKFLOW, "run-terminal").await?,
        Some("success".to_owned())
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs/run-terminal"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("success"));
    Ok(())
}

#[tokio::test]
async fn workflow_builder_create_run_persists_under_its_workflow() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{BUILDER_ACTION}/create-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let run_id = body["runId"].as_str().expect("runId string");
    assert!(!run_id.is_empty());

    assert_eq!(
        stored_status(&pool, BUILDER_ACTION, run_id).await?,
        Some("pending".to_owned())
    );
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["workflowName"], json!(BUILDER_ACTION));
    assert_eq!(body["status"], json!("pending"));
    Ok(())
}

async fn seed_run_at(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
    status: &str,
    created_at: DateTime<Utc>,
    resource_id: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    let snapshot = json!({
        "runId": run_id,
        "status": status,
        "timestamp": created_at.timestamp_millis(),
        "value": {},
        "context": {}
    });
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $5, $5, $6, $6)",
    )
    .bind(workflow)
    .bind(run_id)
    .bind(resource_id)
    .bind(snapshot)
    .bind(created_at.naive_utc())
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

fn base_timestamp() -> Result<DateTime<Utc>, Box<dyn Error>> {
    DateTime::from_timestamp_millis(1_700_000_000_000).ok_or("base timestamp".into())
}

#[tokio::test]
async fn runs_list_scopes_to_action_orders_newest_first_and_reads_back_created_run()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    let newer = base + Duration::seconds(60);
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-old", "success", base, None).await?;
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-new", "running", newer, Some("res-1")).await?;
    seed_run_at(
        &pool,
        BUILDER_ACTION,
        "run-builder",
        "pending",
        base + Duration::seconds(30),
        None,
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(2));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0]["runId"], json!("run-new"));
    assert_eq!(runs[1]["runId"], json!("run-old"));
    assert_eq!(runs[0]["workflowName"], json!(TEMPLATE_WORKFLOW));
    assert_eq!(runs[0]["resourceId"], json!("res-1"));
    assert!(runs[0]["workflowName"].as_str().is_some_and(|name| !name.is_empty()));
    assert!(runs[0]["runId"].as_str().is_some_and(|run_id| !run_id.is_empty()));
    assert!(runs[1].get("resourceId").is_none());
    assert_eq!(runs[0]["snapshot"]["status"], json!("running"));
    assert_eq!(
        runs[0]["createdAt"],
        json!(newer.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );
    assert!(runs[0]["updatedAt"].is_string());

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-builder"));
    assert_eq!(runs[0]["workflowName"], json!(BUILDER_ACTION));

    let (status, created) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let run_id = created["runId"].as_str().ok_or("runId")?;
    let (status, listed) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["total"], json!(3));
    let runs = listed["runs"].as_array().ok_or("runs array")?;
    assert!(runs.iter().any(|run| {
        run["runId"] == json!(run_id) && run["snapshot"]["status"] == json!("pending")
    }));
    Ok(())
}

#[tokio::test]
async fn runs_list_resource_filter_and_empty_page_past_end() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-res1", "running", base, Some("res-1")).await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-res2",
        "running",
        base + Duration::seconds(60),
        Some("res-2"),
    )
    .await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-none",
        "running",
        base + Duration::seconds(120),
        None,
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?resourceId=res-1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-res1"));
    assert_eq!(runs[0]["resourceId"], json!("res-1"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?resourceId=res-missing"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"runs":[],"total":0}));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?page=5&perPage=10"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"runs":[],"total":3}));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?page=0&perPage=2"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(3));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0]["runId"], json!("run-none"));
    assert_eq!(runs[1]["runId"], json!("run-res2"));
    Ok(())
}

#[tokio::test]
async fn runs_list_status_filter_and_enum_validation() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-running", "running", base, None).await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-success",
        "success",
        base + Duration::seconds(60),
        None,
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?status=running"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-running"));
    assert_eq!(runs[0]["snapshot"]["status"], json!("running"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?status=success"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-success"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?status=bogus"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid query parameters","issues":[{"field":"status","message":STATUS_ENUM_ISSUE}]})
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_limit_offset_normalizes_to_page() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-t0", "running", base, None).await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-t1",
        "running",
        base + Duration::seconds(60),
        None,
    )
    .await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-t2",
        "running",
        base + Duration::seconds(120),
        None,
    )
    .await?;

    // DESC order is run-t2, run-t1, run-t0.
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?limit=1&offset=1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(3));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-t1"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?limit=2&offset=3"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(3));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-t0"));
    Ok(())
}

#[tokio::test]
async fn runs_list_rejects_invalid_query_fields() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;
    let path = |query: &str| format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?{query}");
    let invalid_query = |field: &str, message: &str| {
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]})
    };
    let cases = [
        (
            path("page=-1"),
            invalid_query("page", "Too small: expected number to be >=0"),
        ),
        (
            path("perPage=1.5"),
            invalid_query("perPage", "Invalid input: expected int, received number"),
        ),
        (
            path("fromDate=not-a-date"),
            invalid_query("fromDate", "Invalid input: expected date, received Date"),
        ),
        (
            path("page=1&page=2"),
            invalid_query("page", "Invalid input: expected number, received NaN"),
        ),
        (
            path("resourceId=a&resourceId=b"),
            invalid_query("resourceId", "Invalid input: expected string, received array"),
        ),
        (
            path("status=running&status=failed"),
            invalid_query("status", STATUS_ENUM_ISSUE),
        ),
        (
            path("summary=bogus"),
            invalid_query("summary", "Invalid input: expected boolean, received string"),
        ),
        (
            path("summary={\"x\":1}"),
            invalid_query("summary", "Invalid input: expected boolean, received string"),
        ),
    ];
    for (path, expected) in cases {
        let (status, body) = request(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(body, expected);
    }

    let (status, body) = request(&router, Method::GET, &path("perPage=0"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error":"perPage must be a positive integer"}));
    Ok(())
}

#[tokio::test]
async fn runs_list_summary_reduces_snapshot_to_status_and_timestamp()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    let snapshot = json!({
        "runId": "run-summary",
        "status": "success",
        "timestamp": 12345,
        "value": {"phase": "input"},
        "context": {"scheduleTrigger": {"scheduleId": "sched-1"}},
        "activeStepsPath": {"step-a": {}},
        "parentWorkflow": {
            "workflowId": "parent-flow",
            "runId": "parent-run",
            "executionPath": [0, 1]
        }
    });
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $4, $4, $4)",
    )
    .bind(TEMPLATE_WORKFLOW)
    .bind("run-summary")
    .bind(snapshot)
    .bind(base.naive_utc())
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $4, $4, $4)",
    )
    .bind(TEMPLATE_WORKFLOW)
    .bind("run-string-snapshot")
    .bind(json!("not-json"))
    .bind(base + Duration::seconds(60))
    .execute(&pool)
    .await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?summary=true"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0]["runId"], json!("run-string-snapshot"));
    assert_eq!(runs[0]["snapshot"], json!(""));
    assert_eq!(runs[1]["runId"], json!("run-summary"));
    assert_eq!(
        runs[1]["snapshot"],
        json!({"status":"success","timestamp":12345})
    );
    assert!(runs[1]["snapshot"].get("parentWorkflow").is_none());
    assert!(runs[1]["snapshot"].get("value").is_none());
    assert!(runs[1]["snapshot"].get("context").is_none());
    assert!(runs[1]["snapshot"].get("activeStepsPath").is_none());
    assert!(runs[1]["workflowName"].as_str().is_some_and(|name| !name.is_empty()));
    assert!(runs[1]["runId"].as_str().is_some_and(|run_id| !run_id.is_empty()));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(
        runs[1]["snapshot"]["parentWorkflow"]["workflowId"],
        json!("parent-flow")
    );
    assert_eq!(runs[1]["snapshot"]["status"], json!("success"));
    Ok(())
}

#[tokio::test]
async fn runs_list_composed_date_status_resource_filter() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-a", "running", base, Some("res-1")).await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-b",
        "running",
        base + Duration::seconds(60),
        Some("res-2"),
    )
    .await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-c",
        "success",
        base + Duration::seconds(120),
        Some("res-1"),
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!(
            "/api/agent-builder/{TEMPLATE_ACTION}/runs?fromDate={}&toDate={}&status=running&resourceId=res-2",
            base.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            (base + Duration::seconds(90)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["runId"], json!("run-b"));
    assert_eq!(runs[0]["resourceId"], json!("res-2"));
    assert_eq!(runs[0]["snapshot"]["status"], json!("running"));
    assert_eq!(
        runs[0]["createdAt"],
        json!((base + Duration::seconds(60)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    );

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?status=running&resourceId=res-1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs[0]["runId"], json!("run-a"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!(
            "/api/agent-builder/{TEMPLATE_ACTION}/runs?fromDate=Nov%2014%202023&toDate=Nov%2015%202023"
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(3));
    Ok(())
}

#[tokio::test]
async fn runs_list_unknown_action_returns_action_error() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agent-builder/no-such-action/runs",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error":"Invalid agent-builder action: no-such-action"}));

    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agent-builder/no-such-action/runs?page=-1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Too small: expected number to be >=0"}]})
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_aggregates_all_query_issues_in_schema_order() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!(
            "/api/agent-builder/{TEMPLATE_ACTION}/runs?page=-1&perPage=1.5&status=bogus&summary=x"
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid query parameters","issues":[
            {"field":"page","message":"Too small: expected number to be >=0"},
            {"field":"perPage","message":"Invalid input: expected int, received number"},
            {"field":"status","message":STATUS_ENUM_ISSUE},
            {"field":"summary","message":"Invalid input: expected boolean, received string"}
        ]})
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_blank_numbers_coerce_to_zero() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    seed_run(&pool, TEMPLATE_WORKFLOW, "run-blank-a", "success", base, None).await?;
    seed_run(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-blank-b",
        "running",
        base + Duration::seconds(60),
        Some("res-blank"),
    )
    .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?page=&offset=&limit="),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], json!(2));
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?perPage="),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error":"perPage must be a positive integer"}));
    Ok(())
}

#[tokio::test]
async fn runs_list_rejects_unsafe_integer_page() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?page=9007199254740992"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid query parameters","issues":[{"field":"page","message":"Too big: expected int to be <=9007199254740991"}]})
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_legacy_rows_fall_back_to_created_at() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    let created = base + Duration::seconds(3600);
    let snapshot = json!({"runId": "run-legacy", "status": "success", "timestamp": created.timestamp_millis()});
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $4, NULL, NULL)",
    )
    .bind(TEMPLATE_WORKFLOW)
    .bind("run-legacy")
    .bind(snapshot)
    .bind(created.naive_utc())
    .execute(&pool)
    .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len(), 1);
    let expected = created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    assert_eq!(runs[0]["runId"], json!("run-legacy"));
    assert_eq!(runs[0]["createdAt"], json!(expected));
    assert_eq!(runs[0]["updatedAt"], json!(expected));
    Ok(())
}

#[tokio::test]
async fn runs_list_millisecond_boundary_is_inclusive_and_truncated()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    let created = base + Duration::milliseconds(1001) + Duration::microseconds(400);
    let snapshot = json!({"runId": "run-ms", "status": "running", "timestamp": created.timestamp_millis()});
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $4, $4, $4)",
    )
    .bind(TEMPLATE_WORKFLOW)
    .bind("run-ms")
    .bind(snapshot)
    .bind(created)
    .execute(&pool)
    .await?;
    let from = base + Duration::milliseconds(1001) + Duration::microseconds(600);
    let (status, body) = request(
        &router,
        Method::GET,
        &format!(
            "/api/agent-builder/{TEMPLATE_ACTION}/runs?fromDate={}",
            from.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs[0]["runId"], json!("run-ms"));
    Ok(())
}

#[tokio::test]
async fn runs_list_empty_resource_id_skips_filter() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    seed_run_at(&pool, TEMPLATE_WORKFLOW, "run-res-a", "success", base + Duration::seconds(200), None).await?;
    seed_run_at(
        &pool,
        TEMPLATE_WORKFLOW,
        "run-res-b",
        "success",
        base + Duration::seconds(210),
        Some("res-empty-target"),
    )
    .await?;
    let (_status, plain) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs"),
        None,
    )
    .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?resourceId="),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], plain["total"]);
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?resourceId=res-empty-target"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["total"], json!(1));
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs[0]["runId"], json!("run-res-b"));
    assert_eq!(runs[0]["resourceId"], json!("res-empty-target"));
    Ok(())
}

#[tokio::test]
async fn runs_list_offset_derives_page_with_floor() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    for index in 0..25 {
        seed_run_at(
            &pool,
            TEMPLATE_WORKFLOW,
            &format!("run-floor-{index:02}"),
            "success",
            base + Duration::seconds(index as i64),
            None,
        )
        .await?;
    }
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?perPage=10&offset=25"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let total = body["total"].as_i64().ok_or("total")?;
    let expected_len = total.saturating_sub(20).min(10);
    let runs = body["runs"].as_array().ok_or("runs array")?;
    assert_eq!(runs.len() as i64, expected_len);
    Ok(())
}

#[tokio::test]
async fn runs_list_summary_strips_null_status_and_timestamp()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let base = base_timestamp()?;
    let snapshot = json!({"status": null, "timestamp": 99, "extra": {"deep": true}});
    sqlx::query(
        "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $4, $4, $4)",
    )
    .bind(TEMPLATE_WORKFLOW)
    .bind("run-null-status")
    .bind(snapshot)
    .bind(base + Duration::seconds(300))
    .execute(&pool)
    .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/runs?summary=true"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let runs = body["runs"].as_array().ok_or("runs array")?;
    let target = runs
        .iter()
        .find(|run| run["runId"] == json!("run-null-status"))
        .ok_or("missing run-null-status")?;
    assert_eq!(target["snapshot"], json!({"timestamp": 99}));
    Ok(())
}
