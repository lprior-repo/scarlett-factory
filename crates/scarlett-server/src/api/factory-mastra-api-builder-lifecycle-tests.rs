use std::{error::Error, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::{
    workflow_owner_leases::{claim_run_ownership, release_run_ownership},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const TEMPLATE: &str = "/api/agent-builder/merge-template";
const BUILDER: &str = "/api/agent-builder/workflow-builder";
const TEMPLATE_WORKFLOW: &str = "agent-builder-template";
const BUILDER_WORKFLOW: &str = "workflow-builder";
const RUN: &str = "lifecycle-run";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn router_at(url: &str) -> (PgPool, Router) {
    let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(url);
    let pool = storage.pool.clone();
    let (_stop, stopped) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(pool.clone(), stopped);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    (pool, router)
}

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (pool, router) = router_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    Ok((db, pool, router))
}

async fn send(router: &Router, method: Method, path: &str, body: &str) -> TestResult<Response> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))?;
    Ok(router.clone().oneshot(request).await?)
}

async fn json_response(
    router: &Router,
    method: Method,
    path: &str,
    body: &str,
    expected: StatusCode,
) -> TestResult<Value> {
    let response = send(router, method, path, body).await?;
    assert_eq!(response.status(), expected, "{path}");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/json",
        "{path}"
    );
    Ok(serde_json::from_slice(
        &to_bytes(response.into_body(), 65_536).await?,
    )?)
}

async fn create(router: &Router, action: &str, resource: &str) -> TestResult {
    let path = format!("{action}/create-run?runId={RUN}");
    let body = json!({"resourceId": resource}).to_string();
    assert_eq!(
        json_response(router, Method::POST, &path, &body, StatusCode::OK).await?,
        json!({"runId": RUN})
    );
    Ok(())
}

async fn cancel(router: &Router, action: &str, expected: StatusCode) -> TestResult<Value> {
    let path = format!("{action}/runs/{RUN}/cancel");
    json_response(router, Method::POST, &path, "{}", expected).await
}

async fn detail(router: &Router, action: &str, expected: StatusCode) -> TestResult<Value> {
    let path = format!("{action}/runs/{RUN}");
    json_response(router, Method::GET, &path, "", expected).await
}

async fn assert_listed_run(
    router: &Router,
    action: &str,
    workflow: &str,
    resource: &str,
    status: &str,
) -> TestResult {
    let path = format!("{action}/runs?summary=true");
    let list = json_response(router, Method::GET, &path, "", StatusCode::OK).await?;
    let runs = list["runs"].as_array().ok_or("missing runs array")?;
    assert_eq!(list["total"], 1, "{path}");
    assert_eq!(runs.len(), 1, "{path}");
    assert_eq!(runs[0]["runId"], RUN);
    assert_eq!(runs[0]["workflowName"], workflow);
    assert_eq!(runs[0]["resourceId"], resource);
    assert_eq!(runs[0]["storageVersion"], 2);
    assert_eq!(runs[0]["snapshot"]["status"], status);
    Ok(())
}

async fn storage(pool: &PgPool) -> TestResult<Value> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
            'runs', COALESCE((SELECT jsonb_agg(to_jsonb(r) ORDER BY r.workflow_name, r.run_id)
                             FROM public.mastra_workflow_runs r), '[]'::jsonb),
            'entries', COALESCE((SELECT jsonb_agg(to_jsonb(e) ORDER BY e.workflow_name, e.run_id, e.seq)
                                FROM public.mastra_workflow_run_entries e), '[]'::jsonb),
            'owners', COALESCE((SELECT jsonb_agg(to_jsonb(o) ORDER BY o."runId")
                               FROM public.mastra_workflow_run_owners o), '[]'::jsonb),
            'legacy', COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.workflow_name, s.run_id)
                               FROM public.mastra_workflow_snapshot s), '[]'::jsonb)
        )"#,
    )
    .fetch_one(pool)
    .await?)
}

async fn assert_processing_rejected(router: &Router, path: &str, body: &str) -> TestResult {
    tokio::time::timeout(Duration::from_secs(10), async {
        let response = send(router, Method::POST, path, body).await?;
        let status = response.status();
        assert!(
            matches!(
                status,
                StatusCode::NOT_FOUND
                    | StatusCode::BAD_REQUEST
                    | StatusCode::CONFLICT
                    | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "expected {path} to reject processing, got {status}"
        );
        to_bytes(response.into_body(), 65_536).await?;
        Ok(())
    })
    .await
    .map_err(|_| format!("processing rejection timed out: {path}"))?
}

#[tokio::test]
async fn created_pending_run_is_durable_and_only_readable_under_its_action() -> TestResult {
    let (db, pool, writer) = mounted().await?;
    create(&writer, TEMPLATE, "template-resource").await?;
    drop(writer);

    let saved = storage(&pool).await?;
    let runs = saved["runs"].as_array().ok_or("missing stored runs")?;
    assert_eq!(runs.len(), 1);
    let run = &runs[0];
    assert_eq!(run["workflow_name"], TEMPLATE_WORKFLOW);
    assert_eq!(run["run_id"], RUN);
    assert_eq!(run["resourceId"], "template-resource");
    assert_eq!(run["status"], "pending");
    assert_eq!(run["header"]["runId"], RUN);
    assert_eq!(run["header"]["status"], "pending");
    assert_eq!(
        run["header"]["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );
    let entries = saved["entries"]
        .as_array()
        .ok_or("missing journal entries")?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["workflow_name"], TEMPLATE_WORKFLOW);
    assert_eq!(entries[0]["run_id"], RUN);
    assert_eq!(entries[0]["seq"], run["lastSeq"]);
    assert_eq!(entries[0]["kind"], "state");
    assert_eq!(entries[0]["payload"], json!({}));
    assert_eq!(saved["legacy"], json!([]));
    assert_eq!(saved["owners"], json!([]));

    let (_, reader) = router_at(&db.url());
    let pending = detail(&reader, TEMPLATE, StatusCode::OK).await?;
    assert_eq!(pending["status"], "pending");
    assert_eq!(pending["runId"], RUN);
    assert_eq!(pending["workflowName"], TEMPLATE_WORKFLOW);
    assert_eq!(pending["resourceId"], "template-resource");
    assert_eq!(
        pending["serializedStepGraph"][0]["step"]["id"],
        "clone-template"
    );
    assert_eq!(pending["steps"], json!({}));
    assert_listed_run(
        &reader,
        TEMPLATE,
        TEMPLATE_WORKFLOW,
        "template-resource",
        "pending",
    )
    .await?;
    assert_eq!(
        detail(&reader, BUILDER, StatusCode::NOT_FOUND).await?,
        json!({"error": "Workflow run not found"})
    );
    let other_runs = format!("{BUILDER}/runs?summary=true");
    assert_eq!(
        json_response(&reader, Method::GET, &other_runs, "", StatusCode::OK).await?,
        json!({"runs": [], "total": 0})
    );
    Ok(())
}

#[tokio::test]
async fn joined_process_requests_do_not_change_pending_or_terminal_checkpoints() -> TestResult {
    let (db, pool, router) = mounted().await?;
    create(&router, TEMPLATE, "terminal-resource").await?;
    create(&router, BUILDER, "pending-resource").await?;
    assert_eq!(
        cancel(&router, TEMPLATE, StatusCode::OK).await?,
        json!({"message": "Workflow run cancelled"})
    );
    let before = storage(&pool).await?;

    let pending_start = format!("{BUILDER}/start?runId={RUN}");
    let pending_async = format!("{BUILDER}/start-async?runId={RUN}");
    let terminal_start = format!("{TEMPLATE}/start?runId={RUN}");
    let (start, start_async, terminal) = tokio::join!(
        assert_processing_rejected(&router, &pending_start, "{}"),
        assert_processing_rejected(&router, &pending_async, "{}"),
        assert_processing_rejected(&router, &terminal_start, "{}"),
    );
    start?;
    start_async?;
    terminal?;
    assert_eq!(storage(&pool).await?, before);

    drop(router);
    let (_, reader) = router_at(&db.url());
    for (action, workflow, resource, status) in [
        (TEMPLATE, TEMPLATE_WORKFLOW, "terminal-resource", "canceled"),
        (BUILDER, BUILDER_WORKFLOW, "pending-resource", "pending"),
    ] {
        let found = detail(&reader, action, StatusCode::OK).await?;
        assert_eq!(found["runId"], RUN);
        assert_eq!(found["workflowName"], workflow);
        assert_eq!(found["resourceId"], resource);
        assert_eq!(found["status"], status);
        assert_listed_run(&reader, action, workflow, resource, status).await?;
    }
    Ok(())
}

#[tokio::test]
async fn malformed_lifecycle_json_has_exact_error_shape_and_never_writes() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    create(&router, BUILDER, "well-formed-resource").await?;
    let before = storage(&pool).await?;
    for path in [
        format!("{BUILDER}/create-run?runId=must-not-exist"),
        format!("{BUILDER}/start?runId={RUN}"),
        format!("{BUILDER}/runs/{RUN}/cancel"),
    ] {
        assert_eq!(
            json_response(&router, Method::POST, &path, "{", StatusCode::BAD_REQUEST).await?,
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "body",
                    "message": "Expected property name or '}' in JSON at position 1 (line 1 column 2)"
                }]
            }),
            "{path}"
        );
        assert_eq!(storage(&pool).await?, before, "{path}");
    }
    Ok(())
}

async fn seed_suspended(pool: &PgPool) -> TestResult {
    let header = json!({
        "runId": RUN, "status": "suspended", "timestamp": 2,
        "activeStepsPath": {"planning-and-approval": [4]},
        "suspendedPaths": {"planning-and-approval": [4]},
        "resumeLabels": {}, "waitingPaths": {}
    });
    let steps = Map::from_iter([
        ("input".into(), json!({"workflowName": "draft-flow"})),
        (
            "planning-and-approval".into(),
            json!({"status": "suspended", "suspendPayload": {"question": "Approve draft?"}}),
        ),
    ]);
    let state = json!({"draft": {"name": "draft-flow", "revision": 2}});
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: BUILDER_WORKFLOW,
            run_id: RUN,
            resource_id: Some("draft-resource"),
            thread_id: None,
            header: &header,
            steps: &steps,
            state: Some(&state),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("suspended checkpoint did not commit")?;
    Ok(())
}

fn assert_suspended_detail(detail: &Value) {
    assert_eq!(detail["status"], "suspended");
    assert_eq!(
        detail["initialState"],
        json!({"draft": {"name": "draft-flow", "revision": 2}})
    );
    assert_eq!(detail["payload"], json!({"workflowName": "draft-flow"}));
    assert_eq!(
        detail["suspendedPaths"],
        json!({"planning-and-approval": [4]})
    );
    assert_eq!(
        detail["steps"]["planning-and-approval"],
        json!({"status": "suspended", "suspendPayload": {"question": "Approve draft?"}})
    );
}

async fn seed_released_owner(pool: &PgPool) -> TestResult<i64> {
    let owner = "suspended-checkpoint-owner";
    let claim = claim_run_ownership(pool, RUN, owner, 60_000, false, None).await?;
    assert!(claim.acquired);
    let generation = claim.record.ok_or("missing owner record")?.generation;
    assert!(release_run_ownership(pool, RUN, generation, owner).await?);
    Ok(generation)
}

#[tokio::test]
async fn suspended_cancel_rolls_back_failed_write_and_retains_the_journal_on_retry() -> TestResult {
    let (db, pool, router) = mounted().await?;
    seed_suspended(&pool).await?;
    let suspended = detail(&router, BUILDER, StatusCode::OK).await?;
    assert_suspended_detail(&suspended);
    let generation = seed_released_owner(&pool).await?;
    let before = storage(&pool).await?;
    assert_eq!(
        cancel(&router, TEMPLATE, StatusCode::NOT_FOUND).await?,
        json!({"error": "Workflow run not found"})
    );
    assert_eq!(storage(&pool).await?, before);

    let resume = format!("{BUILDER}/resume?runId={RUN}");
    assert_processing_rejected(&router, &resume, r#"{"step":"planning-and-approval"}"#).await?;
    assert_eq!(storage(&pool).await?, before);

    sqlx::query("ALTER TABLE public.mastra_workflow_runs ADD CONSTRAINT reject_cancel CHECK (status <> 'canceled')")
        .execute(&pool).await?;
    assert_eq!(
        cancel(&router, BUILDER, StatusCode::INTERNAL_SERVER_ERROR).await?,
        json!({"error": "Error canceling workflow run"})
    );
    assert_eq!(storage(&pool).await?, before);
    assert_eq!(detail(&router, BUILDER, StatusCode::OK).await?, suspended);
    sqlx::query("ALTER TABLE public.mastra_workflow_runs DROP CONSTRAINT reject_cancel")
        .execute(&pool)
        .await?;
    assert_eq!(
        cancel(&router, BUILDER, StatusCode::OK).await?,
        json!({"message": "Workflow run cancelled"})
    );

    let canceled = storage(&pool).await?;
    let mut expected = before;
    expected["runs"][0]["status"] = json!("canceled");
    expected["runs"][0]["header"]["status"] = json!("canceled");
    expected["runs"][0]["updatedAt"] = canceled["runs"][0]["updatedAt"].clone();
    expected["runs"][0]["updatedAtZ"] = canceled["runs"][0]["updatedAtZ"].clone();
    expected["owners"][0]["generation"] = json!(generation + 1);
    expected["owners"][0]["updatedAt"] = canceled["owners"][0]["updatedAt"].clone();
    assert_eq!(canceled, expected);

    drop(router);
    let (_, reader) = router_at(&db.url());
    let mut expected = suspended;
    let found = detail(&reader, BUILDER, StatusCode::OK).await?;
    expected["status"] = json!("canceled");
    expected["updatedAt"] = found["updatedAt"].clone();
    assert_eq!(found, expected);
    assert_listed_run(
        &reader,
        BUILDER,
        BUILDER_WORKFLOW,
        "draft-resource",
        "canceled",
    )
    .await?;
    assert_eq!(
        cancel(&reader, BUILDER, StatusCode::OK).await?,
        json!({"message": "Workflow run cancelled"})
    );
    assert_eq!(storage(&pool).await?, canceled);
    Ok(())
}
