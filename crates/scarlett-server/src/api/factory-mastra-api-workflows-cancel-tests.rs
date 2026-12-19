use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_history_import::{WorkflowHistoryImportPage, import_workflow_history_v1_page},
    workflow_owner_leases::{claim_run_ownership, get_run_ownership, release_run_ownership},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
};
use serde_json::{Map, Value, json};
use std::{error::Error, num::NonZeroU32, sync::Arc};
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
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow,
            run_id,
            resource_id: None,
            thread_id: None,
            header: &json!({"runId":run_id,"status":status,"timestamp":0}),
            steps: &Map::from_iter([("input".into(), json!({"fixture":run_id}))]),
            state: Some(&json!({"retainMe":true})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("checkpoint not written")?;
    Ok(())
}

async fn stored_status(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<Option<String>, Box<dyn Error>> {
    let status: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT status, header->>'status' FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(status.map(|(indexed, header)| {
        assert_eq!(header.as_deref(), Some(indexed.as_str()));
        indexed
    }))
}

async fn stored_checkpoint(pool: &sqlx::PgPool, run_id: &str) -> sqlx::Result<Value> {
    sqlx::query_scalar(
        r#"
        SELECT jsonb_build_object('run', to_jsonb(r), 'entries', (
            SELECT jsonb_agg(to_jsonb(e) ORDER BY e.seq)
            FROM public.mastra_workflow_run_entries e
            WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
        ))
        FROM public.mastra_workflow_runs r
        WHERE r.workflow_name = $1 AND r.run_id = $2
    "#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(pool)
    .await
}

async fn run_count(pool: &sqlx::PgPool, workflow: &str) -> Result<i64, Box<dyn Error>> {
    let count = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.mastra_workflow_runs WHERE workflow_name = $1",
    )
    .bind(workflow)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

#[tokio::test]
async fn cancel_live_checkpoint_retains_state() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-cancel-live", "running").await?;
    let original = stored_checkpoint(&pool, "run-cancel-live").await?;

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
    assert_eq!(body["initialState"], json!({"retainMe":true}));
    assert_eq!(body["payload"], json!({"fixture":"run-cancel-live"}));

    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-cancel-live").await?,
        Some("canceled".to_owned())
    );
    let canceled = stored_checkpoint(&pool, "run-cancel-live").await?;
    assert_eq!(canceled["entries"], original["entries"]);
    assert_eq!(canceled["run"]["runToken"], original["run"]["runToken"]);
    assert_eq!(run_count(&pool, WORKFLOW).await?, 1);
    Ok(())
}

#[tokio::test]
async fn canceled_run_cannot_be_restarted() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-cancel-then-restart";
    seed_run(&pool, WORKFLOW, run_id, "running").await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/{run_id}/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], "Workflow run cancelled");
    let canceled = stored_checkpoint(&pool, run_id).await?;

    for (route, expected) in [
        ("restart", StatusCode::OK),
        ("restart-async", StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let (status, body) = request(
            &router,
            Method::POST,
            &format!("/api/workflows/{WORKFLOW}/{route}?runId={run_id}"),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, expected, "{route}: {body}");
        if route == "restart" {
            assert_eq!(body["message"], "Workflow run restarted");
        } else {
            assert_eq!(body["error"], "This workflow run was not active");
        }
        assert_eq!(
            stored_status(&pool, WORKFLOW, run_id).await?.as_deref(),
            Some("canceled"),
            "{route} must not revive a canceled run",
        );
        assert_eq!(stored_checkpoint(&pool, run_id).await?, canceled, "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn cancel_bailed_run_keeps_terminal_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-bailed", "bailed").await?;
    let original = stored_checkpoint(&pool, "run-bailed").await?;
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
    assert_eq!(stored_checkpoint(&pool, "run-bailed").await?, original);
    Ok(())
}

#[tokio::test]
async fn cancel_terminal_checkpoint_keeps_its_original_status() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run(&pool, WORKFLOW, "run-cancel-terminal", "success").await?;
    let original = stored_checkpoint(&pool, "run-cancel-terminal").await?;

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
    assert_eq!(
        stored_checkpoint(&pool, "run-cancel-terminal").await?,
        original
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
    seed_run(&pool, WORKFLOW, run_id, "bailed").await?;
    let original = stored_checkpoint(&pool, run_id).await?;
    let response = router
        .oneshot(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/workflows/{WORKFLOW}/resume-stream?runId={run_id}"
                ))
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
    assert_eq!(stored_checkpoint(&pool, run_id).await?, original);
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
async fn cancel_legacy_run_requires_explicit_import() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "unimported-cancel";
    sqlx::raw_sql(r#"
        CREATE TABLE IF NOT EXISTS public.mastra_workflow_snapshot (
            workflow_name text NOT NULL, run_id text NOT NULL, snapshot jsonb NOT NULL,
            "createdAt" timestamp NOT NULL, "updatedAt" timestamp NOT NULL,
            PRIMARY KEY (workflow_name, run_id)
        );
        INSERT INTO public.mastra_workflow_snapshot (workflow_name, run_id, snapshot, "createdAt", "updatedAt")
        VALUES ('code-agent-input-processor', 'unimported-cancel', '{"status":"suspended","context":{"input":{"phase":"input"}}}',
            '2024-01-01', '2024-01-01');
    "#).execute(&pool).await?;
    let path = format!("/api/workflows/{WORKFLOW}/runs/{run_id}/cancel");
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Workflow run not found"}));
    assert_eq!(run_count(&pool, WORKFLOW).await?, 0);
    let legacy_status: String = sqlx::query_scalar(
        "SELECT snapshot->>'status' FROM public.mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    ).bind(WORKFLOW).bind(run_id).fetch_one(&pool).await?;
    assert_eq!(legacy_status, "suspended");

    assert_eq!(
        import_workflow_history_v1_page(&pool, NonZeroU32::MIN).await?,
        WorkflowHistoryImportPage::Progress {
            retired: NonZeroU32::MIN
        }
    );
    assert_eq!(
        stored_status(&pool, WORKFLOW, run_id).await?.as_deref(),
        Some("suspended")
    );
    assert_eq!(
        import_workflow_history_v1_page(&pool, NonZeroU32::MIN).await?,
        WorkflowHistoryImportPage::Complete
    );
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"message":"Workflow run cancelled"}));
    assert_eq!(
        stored_status(&pool, WORKFLOW, run_id).await?.as_deref(),
        Some("canceled")
    );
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
    assert_eq!(
        stored_status(&pool, OTHER_WORKFLOW, "run-cancel-scoped")
            .await?
            .as_deref(),
        Some("running")
    );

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
async fn cancel_then_delete_removes_the_run_and_its_journal() -> Result<(), Box<dyn Error>> {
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
    let remaining_entries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.mastra_workflow_run_entries WHERE workflow_name = $1 AND run_id = 'run-cancel-then-delete'",
    )
    .bind(WORKFLOW)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining_entries, 0);
    Ok(())
}

#[tokio::test]
async fn cancel_owned_checkpoint_conflicts_without_changing_the_run() -> Result<(), Box<dyn Error>>
{
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run = "run-cancel-owned";
    let owner = "mounted-cancel-test";
    seed_run(&pool, WORKFLOW, run, "running").await?;
    let original = stored_checkpoint(&pool, run).await?;
    let claim = claim_run_ownership(&pool, run, owner, 60_000, false, None).await?;
    assert!(claim.acquired);
    let lease = claim.record.ok_or("missing lease")?;
    assert!(lease.live);
    let path = format!("/api/workflows/{WORKFLOW}/runs/{run}/cancel");
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error":"Workflow run is currently owned by another executor"})
    );
    assert_eq!(stored_checkpoint(&pool, run).await?, original);
    assert!(release_run_ownership(&pool, run, lease.generation, owner).await?);
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"message":"Workflow run cancelled"}));
    assert_eq!(
        stored_status(&pool, WORKFLOW, run).await?.as_deref(),
        Some("canceled")
    );
    Ok(())
}

#[tokio::test]
async fn cancel_checkpoint_write_failure_is_not_reported_as_canceled() -> Result<(), Box<dyn Error>>
{
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run = "run-cancel-write-error";
    let owner = "released-cancel-test";
    seed_run(&pool, WORKFLOW, run, "running").await?;
    let original = stored_checkpoint(&pool, run).await?;
    let claim = claim_run_ownership(&pool, run, owner, 60_000, false, None).await?;
    assert!(claim.acquired);
    let lease = claim.record.ok_or("missing lease")?;
    assert!(release_run_ownership(&pool, run, lease.generation, owner).await?);
    let released = get_run_ownership(&pool, run)
        .await?
        .ok_or("missing released lease")?;
    sqlx::query("ALTER TABLE public.mastra_workflow_runs ADD CONSTRAINT reject_cancel CHECK (status <> 'canceled')")
        .execute(&pool).await?;
    let path = format!("/api/workflows/{WORKFLOW}/runs/{run}/cancel");
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Error canceling workflow run"}));
    assert_eq!(stored_checkpoint(&pool, run).await?, original);
    assert_eq!(get_run_ownership(&pool, run).await?, Some(released));
    sqlx::query("ALTER TABLE public.mastra_workflow_runs DROP CONSTRAINT reject_cancel")
        .execute(&pool)
        .await?;
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"message":"Workflow run cancelled"}));
    assert_eq!(
        stored_status(&pool, WORKFLOW, run).await?.as_deref(),
        Some("canceled")
    );
    Ok(())
}

#[tokio::test]
async fn cancel_created_run_persists_terminal_status_until_deleted() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/create-run?runId=run-cancel-ephemeral"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("run-cancel-ephemeral"));
    assert_eq!(run_count(&pool, WORKFLOW).await?, 1);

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
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind("run-cancel-ephemeral")
    .fetch_one(&pool)
    .await?;
    assert_eq!(status, "canceled");

    let (status, body) = request(
        &router,
        Method::DELETE,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-ephemeral"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run deleted"));
    assert_eq!(run_count(&pool, WORKFLOW).await?, 0);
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
