use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_owner_leases::{claim_run_ownership, get_run_ownership},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, types::Json};
use std::{error::Error, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, watch},
    time::{sleep, timeout},
};
use tower::ServiceExt;

#[path = "factory-workflow-event-step-tests.rs"]
mod step_events;

const WORKFLOW: &str = "code-agent-input-processor";
const ROUTE: &str = "/api/workflows/code-agent-input-processor/restart-all-active-workflow-runs";
const ROUTE_ASYNC: &str =
    "/api/workflows/code-agent-input-processor/restart-all-active-workflow-runs-async";
fn message() -> Value {
    json!({"message":"All active workflow runs restarted"})
}

const STEP_IDS: [&str; 9] = [
    "processor:task-state",
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:mastracode-account-start-notice",
];

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let (_stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    Ok((db, pool, router))
}

async fn post(router: &Router, path: &str) -> TestResult<Value> {
    let response = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri(path)
                .header("host", "localhost")
                .header("origin", "http://localhost")
                .header("content-type", "application/json")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    Ok(serde_json::from_slice(
        &to_bytes(response.into_body(), 65_536).await?,
    )?)
}

async fn stored_header(pool: &PgPool, run_id: &str) -> TestResult<Value> {
    Ok(sqlx::query_scalar::<_, Json<Value>>(
        "SELECT header FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(pool)
    .await?
    .0)
}

async fn seed_running_run(pool: &PgPool, run_id: &str, native: bool) -> TestResult {
    seed_active_run(pool, run_id, "running", native).await
}

async fn seed_active_run(pool: &PgPool, run_id: &str, status: &str, native: bool) -> TestResult {
    let completed = 3_usize;
    let mut steps = Map::new();
    steps.insert(
        "input".to_owned(),
        json!({"phase":"input","messages":[],"systemMessages":[]}),
    );
    for (index, step_id) in STEP_IDS.iter().take(completed).enumerate() {
        steps.insert(
            (*step_id).to_owned(),
            json!({
                "status":"success",
                "output": json!({"step":index}),
                "startedAt": 1_000_i64 + index as i64,
                "endedAt": 2_000_i64 + index as i64,
            }),
        );
    }
    let graph = STEP_IDS
        .iter()
        .map(|step_id| {
            json!({
                "type":"step",
                "step":{"id":step_id,"component":"PROCESSOR","canSuspend":false},
            })
        })
        .collect::<Vec<_>>();
    let header = json!({
        "runId": run_id,
        "status": status,
        "timestamp": 0,
        "serializedStepGraph": graph,
        "stepExecutionPath": STEP_IDS.iter().take(completed).collect::<Vec<_>>(),
        "activeStepsPath": {},
        "activePaths": [completed as i64 - 1],
        "suspendedPaths": {},
        "waitingPaths": {},
        "resumeLabels": {},
        "__scarlettNativeProcessor": native,
    });
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id,
            resource_id: None,
            thread_id: None,
            header: &header,
            steps: &steps,
            state: Some(&json!({"saved":true})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("active checkpoint was not written")?;
    Ok(())
}

async fn seed_broken_running_run(pool: &PgPool, run_id: &str) -> TestResult {
    let header = json!({
        "runId": run_id,
        "status": "running",
        "timestamp": 0,
        "activeStepsPath": {},
        "activePaths": [],
        "suspendedPaths": {},
        "waitingPaths": {},
        "resumeLabels": {},
        "__scarlettNativeProcessor": true,
    });
    let steps = Map::from_iter([("input".to_owned(), json!({"phase":"input","messages":[]}))]);
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id,
            resource_id: None,
            thread_id: None,
            header: &header,
            steps: &steps,
            state: Some(&json!({"saved":true})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("broken checkpoint was not written")?;
    Ok(())
}

#[tokio::test]
async fn async_route_restarts_eligible_running_run() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    seed_running_run(&pool, "bulk-restart-eligible", true).await?;
    assert_eq!(post(&router, ROUTE_ASYNC).await?, message());
    let header = stored_header(&pool, "bulk-restart-eligible").await?;
    assert_eq!(header["status"], json!("success"));
    assert!(header.get("result").is_some());
    assert_eq!(header["__scarlettNativeProcessor"], json!(true));
    assert_eq!(
        header["stepExecutionPath"]
            .as_array()
            .map(<Vec<Value>>::len),
        Some(STEP_IDS.len()),
    );
    Ok(())
}

#[tokio::test]
async fn bulk_restart_restarts_waiting_run_from_its_checkpoint() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    seed_active_run(&pool, "bulk-restart-waiting", "waiting", true).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(WORKFLOW)
        .bind("bulk-restart-waiting")
        .fetch_one(&pool)
        .await?,
        "waiting",
        "seed must persist the waiting status, not be coerced",
    );
    assert_eq!(post(&router, ROUTE_ASYNC).await?, message());
    let header = stored_header(&pool, "bulk-restart-waiting").await?;
    assert_eq!(
        header["status"],
        json!("success"),
        "a waiting run is active upstream and must be restarted, not skipped: {header}"
    );
    assert!(header.get("result").is_some(), "{header}");
    assert_eq!(header["__scarlettNativeProcessor"], json!(true));
    assert_eq!(
        header["stepExecutionPath"]
            .as_array()
            .map(<Vec<Value>>::len),
        Some(STEP_IDS.len()),
    );
    Ok(())
}

#[tokio::test]
async fn bulk_restart_reaches_eligible_run_past_full_pages_of_held_runs() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    // Two full pages of held runs: the cursor must advance across two page boundaries to reach the tail.
    let held = 2 * super::execution::BULK_RESTART_BATCH_SIZE as usize;
    for index in 0..held {
        let run_id = format!("a-page-held-{index:05}");
        seed_running_run(&pool, &run_id, true).await?;
        let claim = claim_run_ownership(
            &pool,
            &run_id,
            "bulk-restart-page-owner",
            60_000,
            false,
            None,
        )
        .await?;
        assert!(claim.acquired, "{run_id}");
    }
    // run_id is TEXT compared in byte order, so this sorts after every held run: a sweep that
    // examines only its first page never reaches it.
    seed_running_run(&pool, "z-page-eligible", true).await?;

    assert_eq!(post(&router, ROUTE_ASYNC).await?, message());

    let header = stored_header(&pool, "z-page-eligible").await?;
    assert_eq!(
        header["status"],
        json!("success"),
        "an eligible run behind a full page of lease-held runs must still be restarted: {header}"
    );
    assert!(header.get("result").is_some(), "{header}");
    let still_held: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id LIKE 'a-page-held-%' AND status = 'running'",
    )
    .bind(WORKFLOW)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        still_held, held as i64,
        "held runs must be skipped, not stolen"
    );
    Ok(())
}

#[tokio::test]
async fn bulk_restart_skips_run_held_by_live_owner() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    seed_running_run(&pool, "bulk-restart-held", true).await?;
    let claim = claim_run_ownership(
        &pool,
        "bulk-restart-held",
        "bulk-restart-owner",
        60_000,
        false,
        None,
    )
    .await?;
    assert!(claim.acquired);
    let generation = claim
        .record
        .map(|record| record.generation)
        .ok_or("claim without record")?;
    assert_eq!(post(&router, ROUTE_ASYNC).await?, message());
    let header = stored_header(&pool, "bulk-restart-held").await?;
    assert_eq!(header["status"], json!("running"));
    assert!(header.get("result").is_none());
    let ownership = get_run_ownership(&pool, "bulk-restart-held")
        .await?
        .ok_or("ownership row vanished")?;
    assert_eq!(ownership.owner_id, "bulk-restart-owner");
    assert_eq!(ownership.generation, generation);
    assert!(ownership.live);
    Ok(())
}

#[tokio::test]
async fn bulk_restart_isolates_unrestartable_runs() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    seed_running_run(&pool, "bulk-restart-good", true).await?;
    seed_running_run(&pool, "bulk-restart-held", true).await?;
    claim_run_ownership(
        &pool,
        "bulk-restart-held",
        "bulk-restart-owner",
        60_000,
        false,
        None,
    )
    .await?;
    seed_running_run(&pool, "bulk-restart-foreign", false).await?;
    seed_broken_running_run(&pool, "bulk-restart-broken").await?;
    assert_eq!(post(&router, ROUTE_ASYNC).await?, message());
    let good = stored_header(&pool, "bulk-restart-good").await?;
    assert_eq!(good["status"], json!("success"));
    assert!(good.get("result").is_some());
    for run_id in [
        "bulk-restart-held",
        "bulk-restart-foreign",
        "bulk-restart-broken",
    ] {
        let header = stored_header(&pool, run_id).await?;
        assert_eq!(header["status"], json!("running"), "{run_id}");
        assert!(header.get("result").is_none(), "{run_id}");
    }
    assert_eq!(
        stored_header(&pool, "bulk-restart-foreign").await?["__scarlettNativeProcessor"],
        json!(false)
    );
    Ok(())
}

#[tokio::test]
async fn background_route_restarts_after_response() -> TestResult {
    assert_background_restart(ROUTE, message()).await
}

#[tokio::test]
async fn global_restart_recovers_registered_workflow_after_response() -> TestResult {
    assert_background_restart(
        "/__restart-active-workflow-runs",
        json!({"message":"Restarting all active workflow runs..."}),
    )
    .await
}

async fn assert_background_restart(route: &str, expected: Value) -> TestResult {
    let (_db, pool, router) = mounted().await?;
    seed_running_run(&pool, "bulk-restart-background", true).await?;
    let mut gate = pool.begin().await?;
    sqlx::query(
        r#"SELECT pg_advisory_xact_lock(hashtextextended(
            jsonb_build_array('mastra:workflow-owner'::text, $1::text)::text, 0))"#,
    )
    .bind("bulk-restart-background")
    .execute(&mut *gate)
    .await?;
    assert_eq!(
        timeout(Duration::from_secs(5), post(&router, route)).await??,
        expected,
        "the plain route answers while the sweep is still blocked on the run's claim lock"
    );
    assert_eq!(
        stored_header(&pool, "bulk-restart-background").await?["status"],
        json!("running"),
        "the restart must still be pending behind the gate when the response is sent"
    );
    gate.commit().await?;
    let header = timeout(Duration::from_secs(20), async {
        loop {
            let header = stored_header(&pool, "bulk-restart-background").await?;
            if header["status"] == json!("success") {
                return Ok::<_, Box<dyn Error>>(header);
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|cause| cause.to_string())??;
    assert!(header.get("result").is_some());
    Ok(())
}
