use super::*;
use crate::units::parity::mastra::stored_scope::StoredScope;
use scarlett_runtime::{
    pg::workflow_execution_lease::{
        LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease,
    },
    workflow::journal,
};
use serde_json::json;

const WORKFLOW: &str = "mounted-stored-restart";
const BASE: &str = "/api/workflows/mounted-stored-restart";

fn definition() -> Value {
    json!({
        "id": WORKFLOW,
        "metadata": {"scarlettEngine":"scarlett-v1"},
        "inputSchema": {"type":"object"},
        "outputSchema": {"type":"object"},
        "graph": [
            {"id":"prefix","type":"mapping","mapConfig":"{\"value\":{\"value\":\"sentinel\"}}"},
            {"id":"wait","type":"sleep","duration":0}
        ]
    })
}

async fn save(router: &Router) -> TestResult {
    let (status, saved) = send(
        router,
        Method::POST,
        "/api/stored/workflows",
        Some(definition()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    Ok(())
}

async fn create(router: &Router, run_id: &str) -> TestResult {
    let (status, created) = send(
        router,
        Method::POST,
        &format!("{BASE}/create-run?runId={run_id}"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created, json!({"runId":run_id}));
    Ok(())
}

async fn seed_active(
    fx: &Fixture,
    run_id: &str,
    admitted: &Value,
    digest: &str,
) -> TestResult<i64> {
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs SET status='running' WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .execute(&fx.pool)
    .await?;
    let owner = uuid::Uuid::new_v4().to_string();
    let elapsed = chrono::Utc::now().timestamp_millis() - 7_200_000;
    let completed_at = elapsed + 1_000;
    let leased = with_workflow_run_lease(
        &fx.pool,
        WorkflowLeaseRequest {
            run_id,
            owner_id: &owner,
            lease_ttl_ms: Some(30_000.0),
            force: true,
            back_off: false,
        },
        async |fence| {
            let key = journal::RunKey {
                workflow: WORKFLOW,
                run: run_id,
                digest,
            };
            journal::append(&fx.pool, key, fence, 1, admitted).await?;
            journal::append(
                &fx.pool,
                key,
                fence,
                2,
                &json!({"type":"started","index":0,"startedAtMs":elapsed}),
            )
            .await?;
            journal::append(
                &fx.pool,
                key,
                fence,
                3,
                &json!({"type":"completed","index":0,"output":{"value":"sentinel"},"startedAtMs":elapsed,"endedAtMs":completed_at}),
            )
            .await?;
            journal::append(
                &fx.pool,
                key,
                fence,
                4,
                &json!({"type":"started","index":1,"startedAtMs":elapsed}),
            )
            .await?;
            Ok::<(), sqlx::Error>(())
        },
    )
    .await?;
    match leased {
        LeasedWorkflowRun::Settled(result) | LeasedWorkflowRun::LostOwnership(result) => result?,
        LeasedWorkflowRun::Contended(_) => return Err("seed lease was contended".into()),
    }
    Ok(elapsed)
}

async fn source_admission(fx: &Fixture) -> TestResult<(Value, String)> {
    let admitted = sqlx::query_scalar::<_, Value>(
        "SELECT record FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id='mounted-restart-source' AND seq=1",
    )
    .bind(WORKFLOW)
    .fetch_one(&fx.pool)
    .await?;
    let digest = sqlx::query_scalar::<_, String>(
        "SELECT header->>'scarlettDigest' FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id='mounted-restart-source'",
    )
    .bind(WORKFLOW)
    .fetch_one(&fx.pool)
    .await?;
    Ok((admitted, digest))
}

#[tokio::test]
async fn stored_restart_replays_only_the_unfinished_suffix() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    save(&router).await?;
    create(&router, "mounted-restart-source").await?;
    let (status, started) = send(
        &router,
        Method::POST,
        &format!("{BASE}/start-async?runId=mounted-restart-source"),
        Some(json!({"inputData":{}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["status"], "success");
    let (admitted, digest) = source_admission(&fx).await?;

    create(&router, "mounted-restart-target").await?;
    let elapsed = seed_active(&fx, "mounted-restart-target", &admitted, &digest).await?;
    let (status, restarted) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-target"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restarted}");
    assert_eq!(restarted, json!({"message":"Workflow run restarted"}));

    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("{BASE}/runs/mounted-restart-target"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], json!({"value":"sentinel"}));
    assert_eq!(detail["steps"]["prefix"]["startedAt"], json!(elapsed));
    assert_eq!(detail["steps"]["prefix"]["status"], "success");
    assert_eq!(detail["steps"]["wait"]["status"], "success");
    let path: Value = sqlx::query_scalar(
        "SELECT header->'stepExecutionPath' FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id='mounted-restart-target'",
    )
    .bind(WORKFLOW)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(path, json!(["prefix", "wait"]));

    create(&router, "mounted-restart-async").await?;
    seed_active(&fx, "mounted-restart-async", &admitted, &digest).await?;
    let (status, replayed) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart-async?runId=mounted-restart-async"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["status"], "success");
    assert_eq!(replayed["result"], json!({"value":"sentinel"}));
    assert_eq!(replayed["stepExecutionPath"], json!(["prefix", "wait"]));

    let (status, terminal) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-target"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{terminal}");
    Ok(())
}

#[tokio::test]
async fn stored_restart_validates_scope_pin_and_run_state() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    save(&router).await?;

    let (status, missing) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert_eq!(missing["issues"][0]["field"], "runId");
    let (status, absent) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-absent"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{absent}");

    create(&router, "mounted-restart-unpinned").await?;
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs SET status='running', header=header-'scarlettEngine'-'scarlettDigest' WHERE workflow_name=$1 AND run_id='mounted-restart-unpinned'",
    )
    .bind(WORKFLOW)
    .execute(&fx.pool)
    .await?;
    let (status, unpinned) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-unpinned"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{unpinned}");

    create(&router, "mounted-restart-pending").await?;
    let (status, pending) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-pending"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{pending}");

    let foreign = integration_router(&fx, &[]).layer(axum::Extension(StoredScope::new(
        "foreign-org",
        uuid::Uuid::from_u128(0x0340_0000_0000_4000_8000_0000_0000_0002),
        "local",
    )));
    save(&foreign).await?;
    create(&router, "mounted-restart-foreign").await?;
    let (status, foreign_run) = send(
        &foreign,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-foreign"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_run}");
    let (status, own_run) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart?runId=mounted-restart-foreign"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{own_run}");
    Ok(())
}
