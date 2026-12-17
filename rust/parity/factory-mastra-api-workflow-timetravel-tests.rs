use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use std::error::Error;
use std::sync::Arc;
use tokio::sync::Notify;
use tower::ServiceExt;

const INPUT_WORKFLOW: &str = "code-agent-input-processor";
const OUTPUT_WORKFLOW: &str = "code-agent-output-processor";
const RECORD_SEPARATOR: char = '\u{1e}';

const INPUT_STEPS: [&str; 9] = [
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
const OUTPUT_STEPS: [&str; 2] = [
    "processor:cyber-refusal-handler",
    "processor:factory-reply-credential",
];

async fn mounted_router() -> Result<(ReplayDb, Router), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let runtime_pool = storage.pool.clone();
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(runtime_pool, tokio::sync::watch::channel(false).1),
    );
    Ok((db, router))
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value, String), Box<dyn Error>> {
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
    let bytes = to_bytes(response.into_body(), 1_048_576).await?;
    let body_text = String::from_utf8_lossy(&bytes).to_string();
    let json_body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json_body, body_text))
}

fn messages(content: &str) -> Value {
    json!([{"role": "user", "content": content}])
}

fn step_record(phase: &str, content: &str, started_at: i64) -> Value {
    json!({
        "status": "success",
        "startedAt": started_at,
        "endedAt": started_at + 1,
        "payload": {"phase": phase, "messages": messages(content)},
        "output": {"phase": phase, "messages": messages(content)}
    })
}

async fn seed_completed_run(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
    status: &str,
) -> Result<(), Box<dyn Error>> {
    let phase = if workflow == INPUT_WORKFLOW {
        "input"
    } else {
        "outputStep"
    };
    let steps = if workflow == INPUT_WORKFLOW {
        INPUT_STEPS.to_vec()
    } else {
        OUTPUT_STEPS.to_vec()
    };
    let mut context = serde_json::Map::new();
    context.insert(
        "input".to_owned(),
        json!({"phase": phase, "messages": messages("seeded-input")}),
    );
    for (index, id) in steps.iter().enumerate() {
        context.insert(
            id.to_string(),
            step_record(phase, &format!("{id}-out"), 100 + index as i64 * 2),
        );
    }
    let snapshot = json!({
        "runId": run_id,
        "status": status,
        "timestamp": 0,
        "value": {},
        "context": Value::Object(context)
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

async fn stored_snapshot(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
) -> Result<Value, Box<dyn Error>> {
    let snapshot = sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok(snapshot)
}

fn time_travel_path(workflow: &str, route: &str, run_id: &str) -> String {
    format!("/api/workflows/{workflow}/{route}?runId={run_id}")
}

#[tokio::test]
async fn completed_run_time_travel_async_replays_and_persists() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-async";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "success").await?;

    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:task-state"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("success"));
    assert_eq!(body["runId"], json!(run_id));
    assert_eq!(body["steps"]["input"]["phase"], json!("input"));
    for id in INPUT_STEPS {
        assert!(
            body["steps"].get(id).is_some(),
            "missing replayed step {id}"
        );
    }
    let path = body["stepExecutionPath"].as_array().unwrap();
    assert_eq!(path.len(), INPUT_STEPS.len());
    assert_eq!(path[0], json!("processor:task-state"));
    assert_eq!(
        path[INPUT_STEPS.len() - 1],
        json!("processor:mastracode-account-start-notice")
    );
    assert!(body.get("result").is_some());

    let stored = stored_snapshot(&pool, INPUT_WORKFLOW, run_id).await?;
    assert_eq!(stored["status"], json!("success"));
    assert_eq!(stored["steps"]["input"]["phase"], json!("input"));
    for id in INPUT_STEPS {
        assert!(stored["steps"].get(id).is_some(), "persisted missing {id}");
    }
    assert_eq!(
        stored["context"]["input"]["phase"],
        json!("input"),
        "persisted context input should be the replay envelope input"
    );
    assert!(stored.get("result").is_some());
    Ok(())
}

#[tokio::test]
async fn completed_run_time_travel_async_merges_stored_prefix() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-prefix";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "success").await?;

    // Travel to the third step: the two stored prefix records must survive the merge.
    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:factory-environment"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("success"));
    let steps = body["steps"].as_object().unwrap();
    assert!(steps.contains_key("processor:task-state"));
    assert!(steps.contains_key("processor:goal-state"));
    assert!(steps.contains_key("processor:factory-environment"));
    assert!(steps.contains_key("processor:mastracode-account-start-notice"));
    // stepExecutionPath carries the executed steps from the target onward; the prefix survives in steps.
    let path = body["stepExecutionPath"].as_array().unwrap();
    assert_eq!(path.len(), INPUT_STEPS.len() - 2);
    assert_eq!(path[0], json!("processor:factory-environment"));
    assert_eq!(path[1], json!("processor:factory-sessions"));
    assert_eq!(
        path[INPUT_STEPS.len() - 3],
        json!("processor:mastracode-account-start-notice")
    );
    assert_eq!(body["steps"]["input"]["phase"], json!("input"));
    Ok(())
}

#[tokio::test]
async fn completed_run_time_travel_stream_emits_executed_steps() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-stream";
    seed_completed_run(&pool, OUTPUT_WORKFLOW, run_id, "success").await?;

    let (status, _, body_text) = request(
        &router,
        Method::POST,
        &time_travel_path(OUTPUT_WORKFLOW, "time-travel-stream", run_id),
        Some(json!({"step": "processor:cyber-refusal-handler"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let events: Vec<Value> = body_text
        .split(RECORD_SEPARATOR)
        .filter(|frame| !frame.trim().is_empty())
        .filter_map(|frame| serde_json::from_str(frame).ok())
        .collect();
    assert_eq!(events.len(), 1 + OUTPUT_STEPS.len() * 2 + 1);
    assert_eq!(events[0]["type"], json!("workflow-start"));
    let starts = events
        .iter()
        .filter(|event| event["type"] == json!("workflow-step-start"))
        .count();
    let results = events
        .iter()
        .filter(|event| event["type"] == json!("workflow-step-result"))
        .count();
    assert_eq!(starts, OUTPUT_STEPS.len());
    assert_eq!(results, OUTPUT_STEPS.len());
    let last = events.last().unwrap();
    assert_eq!(last["type"], json!("workflow-finish"));
    assert_eq!(last["payload"]["workflowStatus"], json!("success"));
    assert!(last["payload"]["finalWorkflowResult"].is_object());
    Ok(())
}

#[tokio::test]
async fn running_run_time_travel_conflicts_on_both_routes() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-running";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "running").await?;

    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:task-state"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!("WORKFLOW_TIME_TRAVEL_RUN_RUNNING"));

    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-stream", run_id),
        Some(json!({"step": "processor:task-state"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!("WORKFLOW_TIME_TRAVEL_RUN_RUNNING"));
    Ok(())
}

#[tokio::test]
async fn unknown_time_travel_step_returns_graph_error() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-unknown";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "success").await?;

    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:does-not-exist"})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("the step does not exist in the current execution graph"),
        "unexpected error body: {body}"
    );
    Ok(())
}

#[tokio::test]
async fn completed_output_processor_run_time_travel_replays() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-output";
    seed_completed_run(&pool, OUTPUT_WORKFLOW, run_id, "success").await?;

    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(OUTPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:cyber-refusal-handler"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], json!("success"));
    assert_eq!(body["runId"], json!(run_id));
    let path = body["stepExecutionPath"].as_array().unwrap();
    assert_eq!(path.len(), OUTPUT_STEPS.len());
    assert_eq!(path[0], json!("processor:cyber-refusal-handler"));
    let stored = stored_snapshot(&pool, OUTPUT_WORKFLOW, run_id).await?;
    assert_eq!(stored["status"], json!("success"));
    Ok(())
}

#[tokio::test]
async fn nested_bogus_time_travel_path_is_rejected() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-nested-bogus";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "success").await?;

    // A valid first segment must not mask a bogus nested tail.
    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:task-state.processor:not-real"})),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("nested path segment"),
        "unexpected error body: {body}"
    );
    Ok(())
}

#[tokio::test]
async fn consecutive_time_travel_replays_from_persisted_context() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-consecutive";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "success").await?;

    // First travel to step index 0 settles and persists context.input + context[task-state].
    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:task-state"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let stored_first = stored_snapshot(&pool, INPUT_WORKFLOW, run_id).await?;
    let task_state_output = stored_first["context"]["processor:task-state"]["output"].clone();
    assert!(
        task_state_output.is_object(),
        "first travel must persist the task-state output into context"
    );

    // Second travel to step index 1 must consume the first travel's persisted task-state output.
    let (status, body, _) = request(
        &router,
        Method::POST,
        &time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id),
        Some(json!({"step": "processor:goal-state"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["input"], task_state_output,
        "second travel execution input must be the prior step's persisted output"
    );

    let stored_second = stored_snapshot(&pool, INPUT_WORKFLOW, run_id).await?;
    assert_eq!(stored_second["status"], json!("success"));
    assert!(
        stored_second["context"]["processor:goal-state"].is_object(),
        "second travel must persist the goal-state record into context"
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_cancel_exact_snapshot_cas_conflicts() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "run-tt-cas-conflict";
    seed_completed_run(&pool, INPUT_WORKFLOW, run_id, "success").await?;

    // Lock the row and hold it: time-travel reads the committed success snapshot, computes its
    // settle payload, then blocks on its UPDATE. We cancel underneath it, so the exact
    // `snapshot = prior` compare-and-replace misses and the settle must surface as a conflict.
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 FOR NO KEY UPDATE",
    )
    .bind(INPUT_WORKFLOW)
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await?;

    let tt_router = router.clone();
    let tt_path = time_travel_path(INPUT_WORKFLOW, "time-travel-async", run_id);
    let handle = tokio::spawn(async move {
        request(
            &tt_router,
            Method::POST,
            &tt_path,
            Some(json!({"step": "processor:task-state"})),
        )
        .await
    });
    // Let the request reach its blocked UPDATE before the cancel commits.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    sqlx::query(
        "UPDATE mastra_workflow_snapshot SET snapshot = jsonb_set(snapshot, '{status}', '\"canceled\"'), \"updatedAt\" = now() AT TIME ZONE 'UTC', \"updatedAtZ\" = now() WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(INPUT_WORKFLOW)
    .bind(run_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let (status, body, _) = handle.await??;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["code"],
        json!("WORKFLOW_TIME_TRAVEL_ALREADY_CLAIMED"),
        "exact snapshot CAS miss must surface the claimed conflict: {body}"
    );
    Ok(())
}
