//! Pre-ledger rows read through the mounted handlers after startup.

use super::*;
use crate::units::stored_resources::test_support::PROJECT as STORED_PROJECT;
use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::PgPool;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt as _;

const PROJECT: &str = "00000000-0000-4000-8000-000000000093";

struct Upgraded {
    _db: ReplayDb,
    shutdown: tokio::sync::watch::Sender<bool>,
    storage: crate::units::ProjectReads,
    pool: PgPool,
    router: Router,
}

async fn upgraded() -> TestResult<Upgraded> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    storage.native_features = true;
    let pool = storage.pool.clone();
    for sql in [
        include_str!("../../schema/fresh-schema/schema-42db5275.sql"),
        include_str!("../../schema/fresh-schema/rows-42db5275.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&pool).await?;
    }
    sqlx::query(
        r#"UPDATE scarlett_datasets SET "organizationId"='local',"projectId"=$1 WHERE id='dataset'"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_dataset_items SET "organizationId"='local',"projectId"=$1 WHERE "datasetId"='dataset'"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "UPDATE public.scarlett_threads SET project_id = $1::uuid WHERE project_id IS NULL",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    crate::units::observability_store::install(&pool).await?;
    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), shutdown_rx);
    runtime.live_runs.register_run("thread-2", "live-run", true);
    let router = crate::units::router(
        storage.clone(),
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
    .layer(axum::Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    ));
    Ok(Upgraded {
        _db: db,
        shutdown,
        storage,
        pool,
        router,
    })
}

#[tokio::test]
async fn stored_responses_threads_and_messages_stay_readable() -> TestResult {
    let old = upgraded().await?;
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/api/v1/responses/answer")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", PROJECT)
        .body(Body::empty())?;
    let response = timeout(Duration::from_secs(30), old.router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    let response: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["output"][0]["content"][0]["text"], "hi there");
    assert_eq!(response["usage"]["total_tokens"], 5);
    assert_eq!(response["conversation_id"], "thread-1");

    let (status, active) = scoped_send(
        &old.router,
        Method::GET,
        "/api/agent-controller/code/active-runs",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{active}");
    assert_eq!(
        active["runs"],
        json!([{"runId":"live-run","resourceId":PROJECT,"threadId":"thread-2"}])
    );

    let metadata: Value =
        sqlx::query_scalar("SELECT metadata FROM scarlett_threads WHERE id = 'thread-2'")
            .fetch_one(&old.pool)
            .await?;
    let memory = scarlett_runtime::observation::observe::thread_metadata::get_thread_om_metadata(
        Some(&metadata),
    )
    .ok_or("the observed state is not readable")?;
    assert_eq!(memory["currentTask"], "Fix the build");
    assert_eq!(memory["lastObservedMessageCursor"]["id"], "typed");
    assert_eq!(
        metadata["scarlett"]["stateSignals"]["work-item"]["version"],
        3
    );
    assert_eq!(metadata["createdBy"], "scarlett-code");
    assert_eq!(metadata["currentModelId"], "openai/gpt-4o-mini");

    let content: String =
        sqlx::query_scalar("SELECT content FROM scarlett_messages WHERE id = 'worked'")
            .fetch_one(&old.pool)
            .await?;
    // What the tool returned is the user's, and its arguments keep their order.
    assert!(content.contains(
        r#""args":{"path":"package.json","limit":5},"result":{"userData":{"build":true}}"#
    ));
    let content: Value = serde_json::from_str(&content)?;
    let outcome = scarlett_runtime::memory::om::message::tool_outcome(&content["parts"][0])
        .map_err(|error| error.to_string())?;
    assert!(matches!(
        outcome,
        scarlett_runtime::memory::om::message::ToolOutcome::Result { value, .. }
            if value["value"] == "shortened"
    ));
    assert_eq!(
        content["metadata"],
        json!({"scarlett":{"responseBoundary":true}})
    );
    Ok(())
}

#[tokio::test]
async fn stored_prompts_datasets_and_usage_stay_readable() -> TestResult {
    let old = upgraded().await?;
    let stored =
        crate::units::stored_resources::test_support::mount(&old.pool, old.router.clone()).await?;
    let house_style = "/api/stored/prompt-blocks/house-style";
    let (status, hidden) = scoped_send(&stored, Method::GET, house_style, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    sqlx::query(
        r#"UPDATE scarlett_prompt_blocks SET "organizationId"='local',"projectId"=$1 WHERE id='house-style'"#,
    )
    .bind(STORED_PROJECT)
    .execute(&old.pool)
    .await?;
    let (status, block) = scoped_send(&stored, Method::GET, house_style, None).await?;
    assert_eq!(status, StatusCode::OK, "{block}");
    assert_eq!(block["content"], "Be brief.");
    assert_eq!(block["metadata"]["tag"], "kept");

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/datasets/dataset/items")
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", PROJECT)
        .body(Body::from(
            json!({"externalId":"case-1","input":{"prompt":"refund"}}).to_string(),
        ))?;
    let (status, replayed) = send_request(&old.router, request).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["id"], "item");

    let (status, usage) = scoped_send(
        &old.router,
        Method::POST,
        "/api/observability/traces/aggregate",
        Some(
            json!({"timeRange":{"from":"2026-02-10T00:00:00Z","to":"2026-02-10T00:03:00Z"},
            "measures":["tokens.input.sum","tokens.output.sum"]}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{usage}");
    assert_eq!(
        usage["rows"][0]["measures"],
        json!({"tokens.input.sum":13,"tokens.output.sum":7}),
        "{usage}"
    );
    Ok(())
}

async fn scoped_send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let project = if path.starts_with("/api/stored/") { STORED_PROJECT } else { PROJECT };
    let (status, _, bytes) = raw_project(router, method, path, Some(project), body).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn send_request(router: &Router, request: Request<Body>) -> TestResult<(StatusCode, Value)> {
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn imported_workflows_remain_readable_without_remote_dispatch_and_schedules_still_run()
-> TestResult {
    let old = upgraded().await?;
    let (status, _, step) = raw_project(
        &old.router,
        Method::POST,
        "/api/workflows/owner-report/runs/waiting/steps/execute",
        Some(PROJECT),
        Some(
            json!({"stepId":"owner","executionPath":[0],"stepResults":{"input":{}},"state":{},
            "requestContext":{},"input":{},"format":"vnext","perStep":true}),
        ),
    )
    .await?;
    let step: Value = serde_json::from_slice(&step)?;
    assert_eq!(status, StatusCode::CONFLICT, "{step}");
    let graph: String = sqlx::query_scalar(
        "SELECT graph::text FROM scarlett_workflow_definitions WHERE id = 'owner-report' AND org_id = 'local' AND project_id = $1::uuid",
    )
    .bind(PROJECT)
    .fetch_one(&old.pool)
    .await?;
    assert!(graph.contains("scarlett__resourceId"), "{graph}");

    let (status, _, replay) = raw_project(
        &old.router,
        Method::POST,
        "/api/workflows/code-agent-input-processor/time-travel?runId=processed",
        Some(PROJECT),
        Some(json!({"step":"processor:scarlettcode-account-start-notice"})),
    )
    .await?;
    let replay: Value = serde_json::from_slice(&replay)?;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(
        replay,
        json!({"message":"Workflow run time travel started"})
    );

    // With nothing pending the dispatcher deletes its schedule, once it recognises it.
    let dispatcher = tokio::spawn(crate::units::run_notifications(
        old.storage.clone(),
        old.shutdown.subscribe(),
    ));
    timeout(Duration::from_secs(10), async {
        loop {
            let left: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_schedules")
                .fetch_one(&old.pool)
                .await?;
            if left == 0 {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .map_err(|_| "the dispatcher did not recognise its own schedule")??;
    old.shutdown.send(true)?;
    dispatcher.await?;
    Ok(())
}
