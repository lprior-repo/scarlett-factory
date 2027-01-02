use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::workflow_run_checkpoints::{
    WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, types::Json};
use std::error::Error;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const WORKFLOW: &str = "code-agent-input-processor";
const WORKFLOW_PATH: &str = "/api/workflows/code-agent-input-processor";
const TASK: &str = "processor:task-state";
const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";

const STEP_IDS: [&str; 9] = [
    "processor:task-state",
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:scarlettcode-account-start-notice",
];

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    for project in [PROJECT, OTHER_PROJECT] {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::text::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
        )
        .bind(project)
        .execute(&pool)
        .await?;
    }
    Ok((db, pool, crate::units::test_app(storage)))
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    project: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", project)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1_048_576).await?;
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, parsed))
}

async fn post(
    router: &Router,
    route: &str,
    run_id: Option<&str>,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let query = run_id.map_or_else(String::new, |run_id| format!("?runId={run_id}"));
    send(
        router,
        Method::POST,
        &format!("{WORKFLOW_PATH}/{route}{query}"),
        PROJECT,
        Some(body),
    )
    .await
}

async fn detail(router: &Router, run_id: &str) -> TestResult<Value> {
    let (status, body) = send(
        router,
        Method::GET,
        &format!("{WORKFLOW_PATH}/runs/{run_id}"),
        PROJECT,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

async fn stored(pool: &PgPool, run_id: &str, project: &str) -> TestResult<Value> {
    Ok(sqlx::query_scalar::<_, Json<Value>>(
        r#"SELECT jsonb_build_object(
               'run', to_jsonb(r),
               'entries', COALESCE((
                   SELECT jsonb_agg(to_jsonb(e) ORDER BY e.seq)
                   FROM public.scarlett_workflow_run_entries e
                   WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
               ), '[]'::jsonb)
           )
           FROM public.scarlett_workflow_runs r
           WHERE r.workflow_name = $1 AND r.run_id = $2 AND r.project_id = $3"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(project)
    .fetch_one(pool)
    .await?
    .0)
}

async fn seed(
    pool: &PgPool,
    run_id: &str,
    project: &str,
    header: &Value,
    steps: &Map<String, Value>,
) -> TestResult {
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id,
            resource_id: Some("async-resource"),
            project_id: Some(project),
            thread_id: None,
            header,
            steps,
            state: Some(&json!({"saved":true})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("checkpoint was not written")?;
    Ok(())
}

async fn seed_running(pool: &PgPool, run_id: &str) -> TestResult {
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
        "status": "running",
        "timestamp": 0,
        "serializedStepGraph": graph,
        "stepExecutionPath": STEP_IDS.iter().take(completed).collect::<Vec<_>>(),
        "activeStepsPath": {},
        "activePaths": [completed as i64 - 1],
        "suspendedPaths": {},
        "waitingPaths": {},
        "resumeLabels": {},
        "__scarlettNativeProcessor": true,
    });
    seed(pool, run_id, PROJECT, &header, &steps).await
}

async fn seed_suspended(pool: &PgPool, run_id: &str, project: &str) -> TestResult {
    let header = json!({
        "runId": run_id,
        "status": "suspended",
        "__scarlettNativeProcessor": true,
    });
    let steps = Map::from_iter([("input".to_owned(), json!({"phase":"input"}))]);
    seed(pool, run_id, project, &header, &steps).await
}

async fn completed_run(router: &Router, run_id: &str) -> TestResult<Value> {
    for (route, body) in [
        ("create-run", json!({})),
        (
            "start",
            json!({"inputData":{"phase":"input","messages":[],"systemMessages":[]}}),
        ),
    ] {
        let (status, reply) = post(router, route, Some(run_id), body).await?;
        assert_eq!(status, StatusCode::OK, "{route}: {reply}");
    }
    let detail = detail(router, run_id).await?;
    assert_eq!(detail["status"], "success");
    Ok(detail)
}

#[tokio::test]
async fn legacy_stream_reconnect_returns_only_committed_suffix() -> TestResult {
    let (db, _pool, router) = mounted().await?;
    let read = |router: Router, route: &'static str| async move {
        let request = axum::http::Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(format!("{WORKFLOW_PATH}/{route}"))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("x-scarlett-project", PROJECT)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"inputData":{
                    "phase":"input", "messages":[], "systemMessages":[]
                }})
                .to_string(),
            ))?;
        let response = router.oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 1_048_576).await?;
        Ok::<_, Box<dyn Error>>(
            std::str::from_utf8(&bytes)?
                .split_terminator('\u{1e}')
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?,
        )
    };
    let events = read(router, "stream-legacy?runId=older-run").await?;
    assert_eq!(
        events[0],
        json!({"type":"start","payload":{"runId":"older-run"}})
    );
    assert_eq!(events.last().ok_or("missing finish")?["type"], "finish");
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let fresh = crate::units::test_app(storage);
    let suffix = read(fresh, "observe-stream-legacy?runId=older-run&offset=2").await?;
    assert_eq!(suffix, events[2..]);
    Ok(())
}

#[tokio::test]
async fn start_async_returns_the_full_result_with_a_generated_run_id() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let (status, result) = post(
        &router,
        "start-async",
        None,
        json!({"inputData":{"phase":"input","messages":[],"systemMessages":[]}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "success");
    let run_id = result["runId"].as_str().ok_or("missing runId")?;
    assert!(!run_id.is_empty());
    assert_eq!(result["steps"][TASK]["status"], "success");
    let persisted = detail(&router, run_id).await?;
    assert_eq!(persisted["status"], "success");
    assert_eq!(persisted["result"], result["result"]);
    assert_eq!(
        stored(&pool, run_id, PROJECT).await?["run"]["project_id"],
        json!(PROJECT)
    );
    Ok(())
}

#[tokio::test]
async fn start_async_reuses_a_supplied_run_id() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    let run_id = "start-async-explicit";
    let (status, result) = post(
        &router,
        "start-async",
        Some(run_id),
        json!({"inputData":{"phase":"input","messages":[],"systemMessages":[]}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["runId"], run_id);
    assert_eq!(result["status"], "success");
    assert_eq!(detail(&router, run_id).await?["result"], result["result"]);
    Ok(())
}

#[tokio::test]
async fn start_async_starts_a_run_created_by_create_run() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    let run_id = "start-async-prepared";
    let (status, reply) = post(&router, "create-run", Some(run_id), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let (status, result) = post(
        &router,
        "start-async",
        Some(run_id),
        json!({"inputData":{"phase":"input","messages":[],"systemMessages":[]}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["runId"], run_id);
    assert_eq!(result["status"], "success");
    let detail = detail(&router, run_id).await?;
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], result["result"]);
    Ok(())
}

#[tokio::test]
async fn start_async_conflicts_when_the_run_already_finished() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "start-async-finished";
    completed_run(&router, run_id).await?;
    let before = stored(&pool, run_id, PROJECT).await?;
    let (status, reply) = post(&router, "start-async", Some(run_id), json!({})).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(
        reply,
        json!({"error":"Workflow run cannot be started from status success"})
    );
    assert_eq!(stored(&pool, run_id, PROJECT).await?, before);
    Ok(())
}

#[tokio::test]
async fn restart_async_returns_the_full_restarted_outcome() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "restart-async-running";
    seed_running(&pool, run_id).await?;
    let (status, outcome) = post(&router, "restart-async", Some(run_id), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{outcome}");
    assert_eq!(outcome["runId"], run_id);
    assert_eq!(outcome["status"], "success");
    assert_eq!(outcome["steps"][TASK]["output"], json!({"step":0}));
    assert_eq!(
        outcome["stepExecutionPath"]
            .as_array()
            .map(<Vec<Value>>::len),
        Some(STEP_IDS.len())
    );
    let detail = detail(&router, run_id).await?;
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], outcome["result"]);
    Ok(())
}

#[tokio::test]
async fn restart_async_reports_a_suspended_run_without_executing_it() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "restart-async-suspended";
    seed_suspended(&pool, run_id, PROJECT).await?;
    let before = stored(&pool, run_id, PROJECT).await?;
    let (status, snapshot) = post(&router, "restart-async", Some(run_id), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert_eq!(snapshot["runId"], run_id);
    assert_eq!(snapshot["status"], "suspended");
    assert!(snapshot.get("context").is_some(), "{snapshot}");
    assert_eq!(stored(&pool, run_id, PROJECT).await?, before);
    let (status, reply) = post(&router, "restart", Some(run_id), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({"message":"Workflow run restarted"}));
    Ok(())
}

#[tokio::test]
async fn time_travel_async_returns_the_full_replayed_outcome() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "time-travel-async-completed";
    let before = completed_run(&router, run_id).await?;
    let (status, outcome) = post(
        &router,
        "time-travel-async",
        Some(run_id),
        json!({"step":TASK}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{outcome}");
    let fork = outcome["runId"].as_str().ok_or("missing replay ID")?;
    assert_ne!(fork, run_id);
    assert_eq!(outcome["status"], "success");
    assert_eq!(outcome["result"], before["result"]);
    let detail = detail(&router, fork).await?;
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"], outcome["result"]);
    let unchanged = stored(&pool, run_id, PROJECT).await?;
    let (status, reply) = post(
        &router,
        "time-travel-async",
        Some(run_id),
        json!({"step":"processor:does-not-exist"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(stored(&pool, run_id, PROJECT).await?, unchanged);
    Ok(())
}

#[tokio::test]
async fn time_travel_async_conflicts_while_the_run_is_running() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "time-travel-async-running";
    seed_running(&pool, run_id).await?;
    let before = stored(&pool, run_id, PROJECT).await?;
    let (status, reply) = post(
        &router,
        "time-travel-async",
        Some(run_id),
        json!({"step":TASK}),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(reply["code"], "WORKFLOW_TIME_TRAVEL_RUN_RUNNING");
    assert_eq!(stored(&pool, run_id, PROJECT).await?, before);
    Ok(())
}

#[tokio::test]
async fn resume_variants_leave_the_suspended_checkpoint_untouched() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "resume-async-suspended";
    seed_suspended(&pool, run_id, PROJECT).await?;
    let before = stored(&pool, run_id, PROJECT).await?;
    for route in ["resume", "resume-async", "resume-no-wait", "resume-stream"] {
        let (status, reply) = post(&router, route, Some(run_id), json!({})).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{route}: {reply}");
        assert_eq!(
            reply,
            json!({"error":"Native processor workflows have no resumable steps"}),
            "{route}: {reply}"
        );
        assert_eq!(stored(&pool, run_id, PROJECT).await?, before, "{route}");
    }
    Ok(())
}

#[tokio::test]
async fn async_replay_routes_require_a_run_id() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    for route in [
        "restart-async",
        "resume-async",
        "resume-no-wait",
        "resume-stream",
        "time-travel-async",
    ] {
        let (status, reply) = post(&router, route, None, json!({})).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {reply}");
    }
    Ok(())
}

#[tokio::test]
async fn async_routes_answer_not_found_for_unknown_workflows() -> TestResult {
    let (_db, _pool, router) = mounted().await?;
    for route in ["start-async", "restart-async", "time-travel-async"] {
        let (status, reply) = send(
            &router,
            Method::POST,
            &format!("/api/workflows/not-a-workflow/{route}?runId=some-run"),
            PROJECT,
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {reply}");
    }
    Ok(())
}

#[tokio::test]
async fn replay_routes_do_not_reach_another_projects_run() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let run_id = "cross-project-run";
    seed_suspended(&pool, run_id, OTHER_PROJECT).await?;
    let before = stored(&pool, run_id, OTHER_PROJECT).await?;
    for route in ["restart-async", "resume-async", "time-travel-async"] {
        let (status, reply) = post(&router, route, Some(run_id), json!({})).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{route}: {reply}");
        assert_eq!(
            stored(&pool, run_id, OTHER_PROJECT).await?,
            before,
            "{route}"
        );
    }
    Ok(())
}
