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

const WORKFLOW: &str = "code-agent-input-processor";
const OTHER_WORKFLOW: &str = "code-agent-output-processor";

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
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost");
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let request =
        builder.body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))?;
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
async fn cancel_live_snapshot_run_persists_canceled_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-cancel-live", "running").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-live/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-live"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("canceled"));

    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-cancel-live").await?,
        Some("canceled".to_owned())
    );
    assert_eq!(run_count(&pool, WORKFLOW).await?, 1);
    Ok(())
}

#[tokio::test]
async fn cancel_bailed_run_keeps_terminal_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-bailed", "bailed").await?;
    let path = format!("/api/workflows/{WORKFLOW}/runs/run-bailed");
    let (status, _) = request(&router, Method::POST, &format!("{path}/cancel"), None).await?;
    assert_eq!(status, StatusCode::OK);
    let (status, result) = request(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["status"], "bailed");
    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-bailed")
            .await?
            .as_deref(),
        Some("bailed")
    );
    Ok(())
}
#[tokio::test]
async fn cancel_terminal_snapshot_run_keeps_its_original_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-cancel-terminal", "success").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-terminal/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-terminal"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("success"));

    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-cancel-terminal").await?,
        Some("success".to_owned())
    );
    assert_eq!(run_count(&pool, WORKFLOW).await?, 1);
    Ok(())
}

#[tokio::test]
async fn terminal_resume_stream_reports_failure_without_running_steps() -> Result<(), Box<dyn Error>>
{
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "resume-stream-terminal";
    let read_snapshot = || {
        sqlx::query_as::<_, (Value, chrono::DateTime<chrono::Utc>)>(
            "SELECT snapshot, \"updatedAtZ\" FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .fetch_one(&pool)
    };
    seed_run(&pool, WORKFLOW, run_id, "bailed").await?;
    let original = read_snapshot().await?;
    let response = router
        .oneshot(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri(format!("/api/workflows/{WORKFLOW}/resume-stream?runId={run_id}"))
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"step":"processor:goal-state"}"#))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/plain");
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    let framed = bytes
        .strip_suffix(&[0x1e])
        .ok_or("missing record terminator")?;
    let records = framed
        .split(|byte| *byte == 0x1e)
        .map(serde_json::from_slice::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        records,
        [
            json!({
                "type": "workflow-start", "runId": run_id, "from": "WORKFLOW",
                "payload": {"workflowId": WORKFLOW}
            }),
            json!({
                "type": "workflow-finish", "runId": run_id, "from": "WORKFLOW",
                "payload": {
                    "workflowStatus": "failed",
                    "metadata": {
                        "errorMessage": "This workflow run was not suspended",
                        "error": {
                            "message": "This workflow run was not suspended",
                            "domain": "MASTRA_WORKFLOW",
                            "category": "USER",
                            "code": "WORKFLOW_RUN_NOT_SUSPENDED",
                            "details": {"workflowId": WORKFLOW, "runId": run_id, "status": "bailed"}
                        }
                    },
                    "output": {"usage": {}}
                }
            }),
        ]
    );
    assert_eq!(read_snapshot().await?, original);
    Ok(())
}

#[tokio::test]
async fn suspended_runs_without_a_native_producer_are_not_reported_as_resumed()
-> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let routes = ["resume", "resume-no-wait", "resume-async"];

    for route in routes {
        let run_id = format!("unsupported-{route}");
        seed_run(&pool, WORKFLOW, &run_id, "suspended").await?;
        let before = sqlx::query_scalar::<_, Value>(
            "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(WORKFLOW)
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
        let (status, body) = request(
            &router,
            Method::POST,
            &format!("/api/workflows/{WORKFLOW}/{route}?runId={run_id}"),
            Some(json!({"step":"processor:task-state","resumeData":{"ok":true}})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{route}");
        assert_eq!(body["error"], "native_route_unavailable", "{route}");
        let after = sqlx::query_scalar::<_, Value>(
            "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(WORKFLOW)
        .bind(&run_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(after, before, "{route} must not mutate a run without a producer");
    }
    Ok(())
}

#[tokio::test]
async fn cancel_missing_run_returns_run_not_found() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-missing/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    Ok(())
}

#[tokio::test]
async fn cancel_run_id_is_scoped_to_its_workflow() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, OTHER_WORKFLOW, "run-cancel-scoped", "running").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-scoped/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{OTHER_WORKFLOW}/runs/run-cancel-scoped/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    assert_eq!(
        stored_status(&pool, OTHER_WORKFLOW, "run-cancel-scoped").await?,
        Some("canceled".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn cancel_then_delete_removes_the_snapshot() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-cancel-then-delete", "running").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-then-delete/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    let (status, body) = request(
        &router,
        Method::DELETE,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-then-delete"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run deleted"));

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-then-delete"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    assert_eq!(run_count(&pool, WORKFLOW).await?, 0);
    Ok(())
}

#[tokio::test]
async fn cancel_created_ephemeral_run_matches_the_capture_sequence() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/create-run?runId=run-cancel-ephemeral"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("run-cancel-ephemeral"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-ephemeral/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-ephemeral/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));

    let (status, body) = request(
        &router,
        Method::DELETE,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-ephemeral"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run deleted"));
    Ok(())
}

#[tokio::test]
async fn cancel_unknown_workflow_returns_workflow_not_found() -> Result<(), Box<dyn Error>> {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(
        &router,
        Method::POST,
        "/api/workflows/no-such-workflow/runs/run-cancel-wf/cancel",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow not found"));
    Ok(())
}
