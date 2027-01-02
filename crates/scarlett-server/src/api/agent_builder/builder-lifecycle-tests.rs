use std::{error::Error, time::Duration};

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
use tower::ServiceExt;

const TEMPLATE: &str = "/api/agent-builder/merge-template";
const BUILDER: &str = "/api/agent-builder/workflow-builder";
const TEMPLATE_WORKFLOW: &str = "agent-builder-template";
const BUILDER_WORKFLOW: &str = "workflow-builder";
const RUN: &str = "lifecycle-run";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn router_at(url: &str) -> (PgPool, Router) {
    let storage = crate::units::agent_controller::test_support::storage_at(url);
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage);
    (pool, router)
}

const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-2222-2222-222222222222";

async fn mounted() -> TestResult<(ReplayDb, PgPool, Router)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (pool, router) = router_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::uuid, 'local', 'test', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(OTHER_PROJECT)
    .execute(&pool)
    .await?;
    Ok((db, pool, router))
}

async fn send(router: &Router, method: Method, path: &str, body: &str) -> TestResult<Response> {
    send_as(router, method, path, body, PROJECT).await
}

fn loopback(request: &mut Request<Body>) {
    request
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
}

async fn send_as(
    router: &Router,
    method: Method,
    path: &str,
    body: &str,
    project: &str,
) -> TestResult<Response> {
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", project)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))?;
    loopback(&mut request);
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

async fn create_as(
    router: &Router,
    action: &str,
    run_id: &str,
    resource: &str,
) -> TestResult<Value> {
    let path = format!("{action}/create-run?runId={run_id}");
    let body = json!({"resourceId": resource}).to_string();
    json_response(router, Method::POST, &path, &body, StatusCode::OK).await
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
                             FROM public.scarlett_workflow_runs r), '[]'::jsonb),
            'entries', COALESCE((SELECT jsonb_agg(to_jsonb(e) ORDER BY e.workflow_name, e.run_id, e.seq)
                                FROM public.scarlett_workflow_run_entries e), '[]'::jsonb),
            'owners', COALESCE((SELECT jsonb_agg(to_jsonb(o) ORDER BY o."runId")
                               FROM public.scarlett_workflow_run_owners o), '[]'::jsonb),
            'legacy', COALESCE((SELECT jsonb_agg(to_jsonb(s) ORDER BY s.workflow_name, s.run_id)
                               FROM public.scarlett_workflow_snapshot s), '[]'::jsonb)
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
    assert_eq!(
        create_as(&writer, TEMPLATE, RUN, "different-resource-on-replay").await?,
        json!({"runId": RUN})
    );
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
async fn template_cancel_is_owner_scoped_and_persists_cancellation() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    create(&router, TEMPLATE, "template-owner").await?;
    let foreign = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(format!("{TEMPLATE}/runs/{RUN}/cancel"))
        .header(header::HOST, "example.com")
        .header(header::ORIGIN, "http://example.com")
        .body(Body::empty())?;
    let response = router.clone().oneshot(foreign).await?;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    to_bytes(response.into_body(), 65_536).await?;
    assert_eq!(
        detail(&router, TEMPLATE, StatusCode::OK).await?["status"],
        "pending"
    );

    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = jsonb_set(header, '{__scarlettTemplateOwner}', '\"another-user\"'::jsonb, true) WHERE workflow_name = $1 AND run_id = $2")
        .bind(TEMPLATE_WORKFLOW)
        .bind(RUN)
        .execute(&pool)
        .await?;
    assert_eq!(
        cancel(&router, TEMPLATE, StatusCode::NOT_FOUND).await?["error"],
        "Workflow run not found"
    );
    assert_eq!(
        detail(&router, TEMPLATE, StatusCode::NOT_FOUND).await?["error"],
        "Workflow run not found"
    );
    let hidden = json_response(
        &router,
        Method::POST,
        &format!("{TEMPLATE}/observe?runId={RUN}"),
        "",
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(hidden, json!({"error":"Workflow run not found"}));
    let hidden_create = json_response(
        &router,
        Method::POST,
        &format!("{TEMPLATE}/create-run?runId={RUN}"),
        r#"{"resourceId":"template-owner"}"#,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(hidden_create, json!({"error":"Workflow run not found"}));
    assert_eq!(
        json_response(
            &router,
            Method::GET,
            "/api/workflows/agent-builder-template/runs/lifecycle-run",
            "",
            StatusCode::NOT_FOUND,
        )
        .await?["error"],
        "Workflow not found"
    );
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = jsonb_set(header, '{__scarlettTemplateOwner}', '\"local\"'::jsonb, true) WHERE workflow_name = $1 AND run_id = $2")
        .bind(TEMPLATE_WORKFLOW)
        .bind(RUN)
        .execute(&pool)
        .await?;

    assert_eq!(
        cancel(&router, TEMPLATE, StatusCode::OK).await?,
        json!({"message": "Workflow run cancelled"})
    );
    let found = detail(&router, TEMPLATE, StatusCode::OK).await?;
    assert_eq!(found["status"], "canceled");
    assert_eq!(found["resourceId"], "template-owner");
    assert_listed_run(
        &router,
        TEMPLATE,
        TEMPLATE_WORKFLOW,
        "template-owner",
        "canceled",
    )
    .await?;
    let saved = storage(&pool).await?;
    assert_eq!(saved["runs"][0]["status"], "canceled");
    assert_eq!(
        saved["runs"][0]["header"]["__scarlettTemplateOwner"],
        "local"
    );
    assert_eq!(saved["legacy"], json!([]));
    Ok(())
}

#[tokio::test]
async fn template_stream_persists_import_failure_and_emits_terminal_error() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let response = send(
        &router,
        Method::POST,
        &format!("{TEMPLATE}/stream?runId={RUN}"),
        r#"{"inputData":{}}"#,
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 65_536).await?;
    let events = std::str::from_utf8(&body)?
        .split('\u{1e}')
        .filter(|event| !event.is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["type"], "workflow-start");
    assert_eq!(events[0]["payload"]["workflowId"], TEMPLATE_WORKFLOW);
    assert_eq!(events[0]["runId"], RUN);
    assert_eq!(events[1]["type"], "workflow-finish");
    assert_eq!(events[1]["payload"]["workflowStatus"], "failed");
    assert_eq!(
        events[1]["payload"]["metadata"]["error"],
        "template import is not available"
    );
    let saved = storage(&pool).await?;
    assert_eq!(saved["runs"].as_array().ok_or("missing runs")?.len(), 1);
    assert_eq!(saved["runs"][0]["run_id"], RUN);
    assert_eq!(saved["runs"][0]["status"], "failed");
    assert_eq!(
        saved["runs"][0]["header"]["error"],
        "template import is not available"
    );
    Ok(())
}

#[tokio::test]
async fn template_start_persists_failure_and_observe_replays_error() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    create(&router, TEMPLATE, "local").await?;
    let start = json_response(
        &router,
        Method::POST,
        &format!("{TEMPLATE}/start?runId={RUN}"),
        r#"{"inputData":{}}"#,
        StatusCode::CONFLICT,
    )
    .await?;
    assert_eq!(start, json!({"error":"template import is not available"}));
    let saved = storage(&pool).await?;
    assert_eq!(saved["runs"][0]["status"], "failed");
    assert_eq!(
        saved["runs"][0]["header"]["error"],
        "template import is not available"
    );
    assert_eq!(
        json_response(
            &router,
            Method::POST,
            &format!("{TEMPLATE}/resume?runId={RUN}"),
            r#"{"resumeData":{"approved":true}}"#,
            StatusCode::CONFLICT,
        )
        .await?,
        json!({"error":"template import is not available"})
    );
    assert_eq!(storage(&pool).await?, saved);
    let response = send(
        &router,
        Method::POST,
        &format!("{TEMPLATE}/observe?runId={RUN}"),
        "{}",
    )
    .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/plain");
    let body = to_bytes(response.into_body(), 65_536).await?;
    let events = std::str::from_utf8(&body)?
        .split('\u{1e}')
        .filter(|event| !event.is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(events[0]["type"], "workflow-start");
    assert_eq!(events[0]["payload"]["workflowId"], TEMPLATE_WORKFLOW);
    assert_eq!(
        events.last().ok_or("missing finish event")?["type"],
        "workflow-finish"
    );
    assert_eq!(
        events.last().ok_or("missing finish event")?["payload"]["workflowStatus"],
        "failed"
    );
    assert_eq!(
        events.last().ok_or("missing finish event")?["payload"]["metadata"]["error"],
        "template import is not available"
    );
    assert_eq!(storage(&pool).await?, saved);
    Ok(())
}

#[tokio::test]
async fn builder_actions_never_claim_foreign_checkpoints_with_matching_names() -> TestResult {
    use sha2::{Digest, Sha256};

    let (_db, pool, router) = mounted().await?;
    let root = tempfile::tempdir()?;
    let project = super::planning::canonical_root(root.path())?;
    let project_key = format!(
        "{:x}",
        Sha256::digest(project.as_os_str().as_encoded_bytes())
    );
    let router = router.layer(axum::Extension(super::planning::Project(project)));
    let input = r#"{"inputData":{"action":"edit","workflowName":"missing-flow"}}"#;
    for (action, workflow) in [(BUILDER, BUILDER_WORKFLOW), (TEMPLATE, TEMPLATE_WORKFLOW)] {
        create(&router, action, "local").await?;
        let original: Value = sqlx::query_scalar(
            "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(workflow)
        .bind(RUN)
        .fetch_one(&pool)
        .await?;
        let mut suspended = json!({
            "status":"suspended", "scarlettEngine":"scarlett-v1", "scarlettDigest":"foreign"
        });
        if workflow == BUILDER_WORKFLOW {
            suspended[super::MARKER] = json!(project_key);
        }
        for patch in [
            json!({"scarlettEngine":"scarlett-v1","scarlettDigest":"foreign"}),
            json!({"scarlettEngine":null}),
            json!({"scarlettDigest":false}),
            json!({"__scarlettNativeProcessor":true}),
            json!({"stepExecutionPath":[], "requestContext":{}}),
            json!({"__scarlettTemplateOwner":null}),
            json!({"serializedStepGraph":[{"type":"sleep","id":"pause","duration":1}]}),
            json!({"serializedStepGraph":null}),
            suspended,
        ] {
            let status = patch["status"].as_str().unwrap_or("pending");
            sqlx::query(
                "UPDATE public.scarlett_workflow_runs SET status = $3, header = $4::jsonb || $5::jsonb WHERE workflow_name = $1 AND run_id = $2",
            )
            .bind(workflow)
            .bind(RUN)
            .bind(status)
            .bind(&original)
            .bind(&patch)
            .execute(&pool)
            .await?;
            let before = storage(&pool).await?;
            let requests = [
                ("create-run", "{}"),
                ("start", input),
                ("stream", input),
                ("resume", r#"{"resumeData":{"approved":true}}"#),
            ];
            for (route, body) in requests {
                let path = format!("{action}/{route}?runId={RUN}");
                let result =
                    json_response(&router, Method::POST, &path, body, StatusCode::NOT_FOUND)
                        .await?;
                assert_eq!(
                    result,
                    json!({"error":"Workflow run not found"}),
                    "{path}: {patch}"
                );
            }
            cancel(&router, action, StatusCode::NOT_FOUND).await?;
            assert_eq!(storage(&pool).await?, before, "{workflow}: {patch}");
            assert_eq!(
                detail(&router, action, StatusCode::OK).await?["status"],
                status
            );
        }
    }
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
    let terminal_start = format!("{TEMPLATE}/start?runId={RUN}");
    let template_resume = format!("{TEMPLATE}/resume?runId={RUN}");
    let (start, terminal, resume) = tokio::join!(
        assert_processing_rejected(&router, &pending_start, "{}"),
        assert_processing_rejected(&router, &terminal_start, "{}"),
        assert_processing_rejected(
            &router,
            &template_resume,
            r#"{"resumeData":{"approved":true}}"#
        ),
    );
    start?;
    terminal?;
    resume?;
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
        (super::MARKER): "draft-project",
        "serializedStepGraph": super::builder_graph(BUILDER_WORKFLOW),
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
            project_id: Some(PROJECT),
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

    sqlx::query("ALTER TABLE public.scarlett_workflow_runs ADD CONSTRAINT reject_cancel CHECK (status <> 'canceled')")
        .execute(&pool).await?;
    assert_eq!(
        cancel(&router, BUILDER, StatusCode::INTERNAL_SERVER_ERROR).await?,
        json!({"error": "Error canceling workflow run"})
    );
    assert_eq!(storage(&pool).await?, before);
    assert_eq!(detail(&router, BUILDER, StatusCode::OK).await?, suspended);
    sqlx::query("ALTER TABLE public.scarlett_workflow_runs DROP CONSTRAINT reject_cancel")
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

#[tokio::test]
async fn builder_cancel_run_in_other_project_returns_not_found() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    let header = json!({
        "runId": RUN,
        "status": "pending",
        "timestamp": 0,
        "__scarlettTemplateOwner": "local",
        "activeStepsPath": {},
        "serializedStepGraph": [],
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {}
    });
    let steps = Map::new();
    write_workflow_run_checkpoint(
        &pool,
        WorkflowRunCheckpointRequest {
            workflow_name: TEMPLATE_WORKFLOW,
            run_id: RUN,
            resource_id: Some("other-project-resource"),
            project_id: Some(OTHER_PROJECT),
            thread_id: None,
            header: &header,
            steps: &steps,
            state: None,
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("checkpoint not written")?;

    let path = format!("{TEMPLATE}/runs/{RUN}/cancel");
    let response = send_as(&router, Method::POST, &path, "{}", PROJECT).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
    assert_eq!(body["error"], json!("Workflow run not found"));

    let response = send_as(&router, Method::POST, &path, "{}", OTHER_PROJECT).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
    assert_eq!(body["message"], json!("Workflow run cancelled"));
    Ok(())
}
