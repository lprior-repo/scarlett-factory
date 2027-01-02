use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_history_import::{WorkflowHistoryImportPage, import_workflow_history_v1_page},
    workflow_owner_leases::{claim_run_ownership, get_run_ownership, release_run_ownership},
    workflow_run_checkpoints::{
        RunWriteFence, WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
    },
};
use serde_json::{Map, Value, json};
use std::{error::Error, num::NonZeroU32};
use tower::ServiceExt;

const WORKFLOW: &str = "code-agent-input-processor";
const OTHER_WORKFLOW: &str = "code-agent-output-processor";
const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";

async fn seed_project(pool: &sqlx::PgPool, id: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::text::uuid, 'local', 'test', $2) ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn mounted_router() -> Result<(ReplayDb, Router), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    seed_project(&storage.pool, PROJECT).await?;
    seed_project(&storage.pool, OTHER_PROJECT).await?;
    let router = crate::units::test_app(storage);
    Ok((db, router))
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    request_as(router, method, path, body, PROJECT).await
}

async fn request_as(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    project: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let mut builder = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", project);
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
    seed_run_as(pool, workflow, run_id, status, PROJECT).await
}

async fn seed_run_as(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
    status: &str,
    project: &str,
) -> Result<(), Box<dyn Error>> {
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow,
            run_id,
            resource_id: None,
            project_id: Some(project),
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
        "SELECT status, header->>'status' FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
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
            FROM public.scarlett_workflow_run_entries e
            WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
        ))
        FROM public.scarlett_workflow_runs r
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
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = $1",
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

    for (route, expected) in [("restart", StatusCode::OK)] {
        let (status, body) = request(
            &router,
            Method::POST,
            &format!("/api/workflows/{WORKFLOW}/{route}?runId={run_id}"),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, expected, "{route}: {body}");
        assert_eq!(body["message"], "Workflow run restarted");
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
    let (status, body) = request(&router, Method::POST, &format!("{path}/cancel"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], "Workflow run cancelled");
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
async fn cancel_run_in_other_project_returns_run_not_found() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run_as(
        &pool,
        WORKFLOW,
        "run-cancel-other-project",
        "running",
        OTHER_PROJECT,
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-other-project/cancel"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-cancel-other-project").await?,
        Some("running".to_owned())
    );
    let (status, body) = request_as(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/runs/run-cancel-other-project/cancel"),
        Some(json!({})),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run cancelled"));
    Ok(())
}

#[tokio::test]
async fn cancel_older_run_requires_explicit_import() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "unimported-cancel";
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS public.scarlett_workflow_snapshot (
            workflow_name text NOT NULL, run_id text NOT NULL, snapshot jsonb NOT NULL,
            "resourceId" text,
            "createdAt" timestamp NOT NULL, "updatedAt" timestamp NOT NULL,
            PRIMARY KEY (workflow_name, run_id)
        )
    "#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"
        INSERT INTO public.scarlett_workflow_snapshot (workflow_name, run_id, snapshot, "resourceId", "createdAt", "updatedAt")
        VALUES ('code-agent-input-processor', 'unimported-cancel', '{"status":"suspended","context":{"input":{"phase":"input"}}}',
            'legacy-cancel-owner', '2024-01-01', '2024-01-01')
    "#).execute(&pool).await?;
    sqlx::query(
        r#"
        INSERT INTO public.factory_run_bindings
            (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
             session_id, branch, status, created_at)
        VALUES ('44444444-4444-4444-8444-444444444444', 'local', $1::text::uuid, 'legacy', 'legacy', '',
                'legacy-cancel-owner', '', 'legacy', 'active', now())
    "#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let path = format!("/api/workflows/{WORKFLOW}/runs/{run_id}/cancel");
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Workflow run not found"}));
    assert_eq!(run_count(&pool, WORKFLOW).await?, 0);
    let older_status: String = sqlx::query_scalar(
        "SELECT snapshot->>'status' FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    ).bind(WORKFLOW).bind(run_id).fetch_one(&pool).await?;
    assert_eq!(older_status, "suspended");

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
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = 'run-cancel-then-delete'",
    )
    .bind(WORKFLOW)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remaining_entries, 0);
    Ok(())
}

#[tokio::test]
async fn cancel_owned_run_invalidates_the_owner_fence() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run = "run-cancel-owned";
    let owner = "mounted-cancel-test";
    seed_run(&pool, WORKFLOW, run, "running").await?;
    let claim = claim_run_ownership(&pool, run, owner, 60_000, false, None).await?;
    assert!(claim.acquired);
    let lease = claim.record.ok_or("missing lease")?;
    assert!(lease.live);
    let path = format!("/api/workflows/{WORKFLOW}/runs/{run}/cancel");
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"message":"Workflow run cancelled"}));
    assert_eq!(
        stored_status(&pool, WORKFLOW, run).await?.as_deref(),
        Some("canceled")
    );
    let invalidated = get_run_ownership(&pool, run)
        .await?
        .ok_or("missing invalidated lease")?;
    assert_eq!(invalidated.generation, lease.generation + 1);
    assert_eq!(invalidated.lease_expires_at, None);
    assert!(!invalidated.live);
    let stale_write = write_workflow_run_checkpoint(
        &pool,
        WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id: run,
            resource_id: None,
            project_id: Some(PROJECT),
            thread_id: None,
            header: &json!({"runId":run,"status":"running","timestamp":1}),
            steps: &Map::from_iter([("late".into(), json!({"owner":owner}))]),
            state: None,
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: Some(RunWriteFence {
                run_id: run,
                generation: lease.generation,
                owner_id: owner,
            }),
        },
    )
    .await;
    assert!(matches!(
        stale_write,
        Err(scarlett_runtime::pg::workflow_run_checkpoints::WorkflowRunCheckpointError::Fence(_))
    ));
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
    sqlx::query("ALTER TABLE public.scarlett_workflow_runs ADD CONSTRAINT reject_cancel CHECK (status <> 'canceled')")
        .execute(&pool).await?;
    let path = format!("/api/workflows/{WORKFLOW}/runs/{run}/cancel");
    let (status, body) = request(&router, Method::POST, &path, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Error canceling workflow run"}));
    assert_eq!(stored_checkpoint(&pool, run).await?, original);
    assert_eq!(get_run_ownership(&pool, run).await?, Some(released));
    sqlx::query("ALTER TABLE public.scarlett_workflow_runs DROP CONSTRAINT reject_cancel")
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
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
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

#[tokio::test]
async fn delete_run_in_other_project_returns_run_not_found() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run_as(
        &pool,
        WORKFLOW,
        "run-delete-other-project",
        "success",
        OTHER_PROJECT,
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::DELETE,
        &format!("/api/workflows/{WORKFLOW}/runs/run-delete-other-project"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));
    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-delete-other-project").await?,
        Some("success".to_owned())
    );

    let (status, body) = request_as(
        &router,
        Method::DELETE,
        &format!("/api/workflows/{WORKFLOW}/runs/run-delete-other-project"),
        None,
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["message"], json!("Workflow run deleted"));
    assert_eq!(
        stored_status(&pool, WORKFLOW, "run-delete-other-project").await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn status_run_in_other_project_returns_run_not_found() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_run_as(
        &pool,
        WORKFLOW,
        "run-status-other-project",
        "running",
        OTHER_PROJECT,
    )
    .await?;

    let (status, body) = request(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/run-status-other-project"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], json!("Workflow run not found"));

    let (status, body) = request_as(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/run-status-other-project"),
        None,
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["runId"], json!("run-status-other-project"));
    Ok(())
}
