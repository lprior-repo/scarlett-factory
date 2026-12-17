use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const TEMPLATE_ACTION: &str = "merge-template";
const TEMPLATE_WORKFLOW: &str = "agent-builder-template";
const BUILDER_ACTION: &str = "workflow-builder";

#[path = "factory-mastra-api-builder-run-list-tests.rs"]
mod list_tests;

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
