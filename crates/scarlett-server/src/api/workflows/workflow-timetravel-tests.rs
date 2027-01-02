use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{error::Error, time::Duration};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const INPUT: &str = "code-agent-input-processor";
const OUTPUT: &str = "code-agent-output-processor";
const TASK: &str = "processor:task-state";
const GOAL: &str = "processor:goal-state";
const CYBER: &str = "processor:cyber-refusal-handler";
const REPLY: &str = "processor:factory-reply-credential";
const PROJECT: &str = "11111111-1111-1111-1111-111111111111";

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::text::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    Ok((db, pool, crate::units::test_app(storage)))
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, String)> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", PROJECT)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1_048_576).await?;
    Ok((status, String::from_utf8(bytes.to_vec())?))
}

async fn post(
    router: &Router,
    workflow: &str,
    run_id: &str,
    action: &str,
    body: Value,
) -> TestResult<(StatusCode, String)> {
    request(
        router,
        Method::POST,
        &format!("/api/workflows/{workflow}/{action}?runId={run_id}"),
        Some(body),
    )
    .await
}

async fn completed(router: &Router, workflow: &str, run_id: &str) -> TestResult {
    let phase = if workflow == INPUT {
        "input"
    } else {
        "outputStep"
    };
    for (action, body) in [
        ("create-run", json!({})),
        (
            "start",
            json!({"inputData":{"phase":phase,"messages":[],"stepNumber":37}}),
        ),
    ] {
        let (status, body) = post(router, workflow, run_id, action, body).await?;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
    }
    assert_eq!(detail(router, workflow, run_id).await?["status"], "success");
    Ok(())
}

async fn detail(router: &Router, workflow: &str, run_id: &str) -> TestResult<Value> {
    let (status, body) = request(
        router,
        Method::GET,
        &format!("/api/workflows/{workflow}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(serde_json::from_str(&body)?)
}

#[tokio::test]
async fn completed_run_detail_and_step_results_disappear_after_deletion() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    let run_id = "run-completed-delete";
    completed(&router, INPUT, run_id).await?;
    let stored = detail(&router, INPUT, run_id).await?;
    assert_eq!(stored["runId"], run_id);
    assert_eq!(stored["status"], "success");
    assert_eq!(stored["steps"][TASK]["status"], "success");
    assert!(stored["steps"][TASK].get("output").is_some());
    let path = format!("/api/workflows/{INPUT}/runs/{run_id}");
    let (status, body) = request(&router, Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn completed_run_time_travel_stream_emits_executed_steps() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    let run_id = "run-tt-stream";
    completed(&router, OUTPUT, run_id).await?;
    let before = detail(&router, OUTPUT, run_id).await?;
    let (status, body) = post(
        &router,
        OUTPUT,
        run_id,
        "time-travel-stream",
        json!({"step":REPLY}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let frames = body
        .strip_suffix('\u{1e}')
        .ok_or("missing final record separator")?;
    let events = frames
        .split('\u{1e}')
        .map(serde_json::from_str)
        .collect::<Result<Vec<Value>, _>>()?;
    let [start, step_start, step_result, finish] = events.as_slice() else {
        panic!("expected only the replayed suffix: {events:?}");
    };
    assert_eq!(start["type"], "workflow-start");
    assert_eq!(step_start["type"], "workflow-step-start");
    assert_eq!(step_start["payload"]["id"], REPLY);
    assert_eq!(step_result["type"], "workflow-step-result");
    assert_eq!(step_result["payload"]["id"], REPLY);
    assert_eq!(finish["type"], "workflow-finish");
    assert_eq!(finish["payload"]["workflowStatus"], "success");
    assert_eq!(finish["payload"]["finalWorkflowResult"]["stepNumber"], 37);
    let fork = start["runId"].as_str().ok_or("missing replay ID")?;
    assert_ne!(fork, run_id);
    assert_eq!(detail(&router, OUTPUT, run_id).await?, before);
    let after = detail(&router, OUTPUT, fork).await?;
    assert_eq!(after["result"], finish["payload"]["finalWorkflowResult"]);
    assert_eq!(after["steps"][CYBER], before["steps"][CYBER]);
    assert_eq!(
        after["steps"][REPLY]["output"],
        step_result["payload"]["output"]
    );
    Ok(())
}

#[tokio::test]
async fn running_run_time_travel_conflicts_on_both_routes() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "run-tt-running";
    completed(&router, INPUT, run_id).await?;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_runs
           SET status = 'running', header = jsonb_set(header, '{status}', '"running"')
           WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(INPUT)
    .bind(run_id)
    .execute(&pool)
    .await?;
    let before = detail(&router, INPUT, run_id).await?;
    for route in ["time-travel", "time-travel-stream"] {
        let (status, body) = post(&router, INPUT, run_id, route, json!({"step":TASK})).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let body: Value = serde_json::from_str(&body)?;
        assert_eq!(body["code"], "WORKFLOW_TIME_TRAVEL_RUN_RUNNING");
        assert_eq!(body["error"], "This workflow run is still running, cannot time travel");
    }
    assert_eq!(detail(&router, INPUT, run_id).await?, before);
    Ok(())
}

#[tokio::test]
async fn unknown_or_nested_time_travel_step_leaves_checkpoint_intact() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    let run_id = "run-tt-invalid";
    completed(&router, INPUT, run_id).await?;
    let before = detail(&router, INPUT, run_id).await?;
    for step in [
        json!("processor:does-not-exist"),
        json!([TASK, "processor:not-real"]),
    ] {
        let (status, body) =
            post(&router, INPUT, run_id, "time-travel", json!({"step":step})).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let rejected = step.as_str().or_else(|| step[1].as_str()).ok_or("invalid fixture")?;
        assert!(body.contains(rejected), "{body}");
    }
    assert_eq!(detail(&router, INPUT, run_id).await?, before);
    Ok(())
}

async fn distinguish_checkpoint_steps(pool: &PgPool, run_id: &str) -> TestResult {
    sqlx::query(
        "UPDATE public.scarlett_workflow_run_entries
         SET payload = jsonb_set(payload, '{output,stepNumber}',
             CASE WHEN step_id = $3 THEN '91'::jsonb ELSE '92'::jsonb END)
         WHERE workflow_name = $1 AND run_id = $2 AND step_id IN ($3, $4) AND kind = 'step'",
    )
    .bind(INPUT)
    .bind(run_id)
    .bind(TASK)
    .bind(GOAL)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn consecutive_time_travel_replays_from_persisted_context() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "run-tt-consecutive";
    completed(&router, INPUT, run_id).await?;
    distinguish_checkpoint_steps(&pool, run_id).await?;
    let original = detail(&router, INPUT, run_id).await?;
    let (status, body) = post(&router, INPUT, run_id, "time-travel", json!({"step":TASK})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ack: Value = serde_json::from_str(&body)?;
    let fork = ack["runId"].as_str().ok_or("missing replay ID")?;
    assert_ne!(fork, run_id);
    let before = detail(&router, INPUT, fork).await?;
    assert_eq!(before["steps"][TASK]["output"]["stepNumber"], 37);
    assert_eq!(before["steps"][GOAL]["output"]["stepNumber"], 37);
    let first = detail(&router, INPUT, run_id).await?;
    assert_eq!(first, original);
    assert_eq!(first["steps"][TASK]["output"]["stepNumber"], 91);
    assert_eq!(first["steps"][GOAL]["output"]["stepNumber"], 92);
    let (status, body) = post(&router, INPUT, run_id, "time-travel", json!({"step":GOAL})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ack: Value = serde_json::from_str(&body)?;
    let second = detail(&router, INPUT, ack["runId"].as_str().ok_or("missing replay ID")?).await?;
    assert_eq!(detail(&router, INPUT, run_id).await?, first);
    assert_eq!(detail(&router, INPUT, fork).await?, before);
    assert_eq!(second["status"], "success");
    assert_eq!(second["steps"][TASK], first["steps"][TASK]);
    assert_eq!(second["steps"][GOAL]["output"]["stepNumber"], 37);
    assert_eq!(second["result"]["stepNumber"], 37);
    Ok(())
}

#[tokio::test]
async fn input_override_executes_one_step_on_a_new_run_and_preserves_source() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    let id = "run-tt-input";
    completed(&router, INPUT, id).await?;
    let source = detail(&router, INPUT, id).await?;
    let (status, body) = post(&router, INPUT, id, "time-travel-async", json!({
        "step":TASK, "perStep":true,
        "inputData":{"phase":"input","messages":[],"stepNumber":84},
        "initialState":{"note":"fork"}, "requestContext":{"route":"review"}
    })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let fork: Value = serde_json::from_str(&body)?;
    let fork_id = fork["runId"].as_str().ok_or("missing fork ID")?;
    assert_ne!(fork_id, id);
    assert_eq!(fork["stepExecutionPath"], json!([TASK]));
    assert_eq!(fork["result"]["stepNumber"], 84);
    let persisted = detail(&router, INPUT, fork_id).await?;
    assert_eq!(persisted["steps"][TASK]["output"]["stepNumber"], 84);
    assert!(persisted["steps"].get(GOAL).is_none());
    assert_eq!(detail(&router, INPUT, id).await?, source);
    Ok(())
}

#[tokio::test]
async fn concurrent_cancel_exact_snapshot_cas_conflicts() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "run-tt-cas-conflict";
    completed(&router, INPUT, run_id).await?;
    let mut tx = pool.begin().await?;
    let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(
        "SELECT 1 FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 FOR NO KEY UPDATE",
    )
    .bind(INPUT)
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await?;
    let replay_router = router.clone();
    let replay = tokio::spawn(async move {
        post(
            &replay_router,
            INPUT,
            run_id,
            "time-travel",
            json!({"step":TASK}),
        )
        .await
        .map_err(|error| error.to_string())
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(&pool)
            .await?;
            if blocked {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_runs
           SET status = 'canceled', header = jsonb_set(header - 'result', '{status}', '"canceled"')
           WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(INPUT)
    .bind(run_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let (status, body) = replay.await??;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let body: Value = serde_json::from_str(&body)?;
    assert_eq!(body["code"], "WORKFLOW_TIME_TRAVEL_ALREADY_CLAIMED");
    assert_eq!(detail(&router, INPUT, run_id).await?["status"], "canceled");
    Ok(())
}
