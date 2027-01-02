use super::*;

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

async fn source_admission(fx: &Fixture, run_id: &str) -> TestResult<(Value, String)> {
    let admitted = sqlx::query_scalar::<_, Value>(
        "SELECT record FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id=$2 AND seq=1",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    let digest = sqlx::query_scalar::<_, String>(
        "SELECT header->>'scarlettDigest' FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    Ok((admitted, digest))
}

async fn raw_body(router: &Router, path: &str, body: &str) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", V1_PROJECT)
        .body(Body::from(body.to_owned()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn journal_state(fx: &Fixture, run_id: &str) -> TestResult<(String, i64)> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    let records = sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    Ok((status, records))
}

#[tokio::test]
async fn stored_restart_rejects_a_different_execution_identity() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    save(&router).await?;
    create(&router, "restart-identity-source").await?;
    let (status, started) = send(&router, Method::POST, &format!("{BASE}/start-async?runId=restart-identity-source"), Some(json!({"inputData":{}}))).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let (mut admitted, digest) = source_admission(&fx, "restart-identity-source").await?;
    admitted["executionIdentity"] = json!({"kind":"operator","org":"local","user":"operator","credential":null});
    create(&router, "restart-identity-target").await?;
    seed_active(&fx, "restart-identity-target", &admitted, &digest).await?;
    let before = journal_state(&fx, "restart-identity-target").await?;
    let (status, body) = send(&router, Method::POST, &format!("{BASE}/restart?runId=restart-identity-target"), Some(json!({}))).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(journal_state(&fx, "restart-identity-target").await?, before);
    Ok(())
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
    let (admitted, digest) = source_admission(&fx, "mounted-restart-source").await?;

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
    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/workflows/mounted-stored-restart",
        None,
    ).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    let (status, rejected) = send(
        &router,
        Method::POST,
        &format!("{BASE}/start-async?runId=mounted-new-after-delete"),
        Some(json!({"inputData":{}})),
    ).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{rejected}");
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

    let (status, stored) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart-async?runId=mounted-restart-target"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["status"], json!("success"));
    assert_eq!(stored["result"], json!({"value":"sentinel"}));
    assert_eq!(stored["stepExecutionPath"], json!(["prefix", "wait"]));
    assert_eq!(stored["steps"]["prefix"]["status"], json!("success"));
    assert_eq!(stored["steps"]["wait"]["status"], json!("success"));
    assert!(stored.get("input").is_some(), "{stored}");
    assert_eq!(
        journal_state(&fx, "mounted-restart-target").await?.0,
        "success"
    );
    Ok(())
}

#[tokio::test]
async fn stored_restart_rejects_invalid_bodies_before_any_effect() -> TestResult {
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
    let (admitted, digest) = source_admission(&fx, "mounted-restart-source").await?;
    create(&router, "mounted-restart-invalid").await?;
    seed_active(&fx, "mounted-restart-invalid", &admitted, &digest).await?;
    let before = journal_state(&fx, "mounted-restart-invalid").await?;
    assert_eq!(before, ("running".to_owned(), 4));

    for body in [
        "{",
        "[1,2]",
        "null",
        "{\"requestContext\":null}",
        "{\"requestContext\":[]}",
        "{\"tracingOptions\":\"trace\"}",
    ] {
        let (status, rejected) = raw_body(
            &router,
            &format!("{BASE}/restart?runId=mounted-restart-invalid"),
            body,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {rejected}");
        assert_eq!(
            journal_state(&fx, "mounted-restart-invalid").await?,
            before,
            "rejected body {body} mutated the run"
        );
    }

    let (status, rejected) = raw_body(
        &router,
        &format!("{BASE}/restart-async?runId=mounted-restart-invalid"),
        "{\"tracingOptions\":42}",
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["issues"][0]["field"], json!("tracingOptions"));
    assert_eq!(journal_state(&fx, "mounted-restart-invalid").await?, before);
    Ok(())
}

#[tokio::test]
async fn stored_restart_replays_waiting_and_merges_request_context() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    save(&router).await?;
    create(&router, "mounted-restart-context-source").await?;
    let (status, started) = send(
        &router,
        Method::POST,
        &format!("{BASE}/start-async?runId=mounted-restart-context-source"),
        Some(json!({"inputData":{},"requestContext":{
            "stored":1,"shared":"old",
            "scarlett__authToken":"**redacted**","scarlett__user":{"id":"stored-user"},
            "user":{"id":"legacy-user"}
        }})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let (admitted, digest) = source_admission(&fx, "mounted-restart-context-source").await?;
    assert_eq!(
        admitted["requestContext"],
        json!({
            "stored":1,"shared":"old",
            "scarlett__authToken":"**redacted**","scarlett__user":{"id":"stored-user"},
            "user":{"id":"legacy-user"}
        })
    );

    create(&router, "mounted-restart-waiting").await?;
    seed_active(&fx, "mounted-restart-waiting", &admitted, &digest).await?;
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs
         SET status='waiting', header=jsonb_set(header, '{status}', '\"waiting\"'::jsonb, true)
         WHERE workflow_name=$1 AND run_id='mounted-restart-waiting'",
    )
    .bind(WORKFLOW)
    .execute(&fx.pool)
    .await?;

    let (status, restarted) = send(
        &router,
        Method::POST,
        &format!("{BASE}/restart-async?runId=mounted-restart-waiting"),
        Some(
            json!({"requestContext":{"shared":"new","added":2},"tracingOptions":{},"unknown":true}),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restarted}");
    assert_eq!(restarted["status"], json!("success"));
    assert_eq!(restarted["result"], json!({"value":"sentinel"}));
    let context: Value = sqlx::query_scalar(
        "SELECT header->'requestContext' FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id='mounted-restart-waiting'",
    )
    .bind(WORKFLOW)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(context, json!({"stored":1,"shared":"new","added":2}));
    let stored_admission: Value = sqlx::query_scalar(
        "SELECT record FROM public.scarlett_workflow_engine_events
         WHERE workflow_name=$1 AND run_id='mounted-restart-waiting' AND seq=1",
    )
    .bind(WORKFLOW)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        stored_admission, admitted,
        "restart rewrote pinned admission"
    );
    let (status, records) = journal_state(&fx, "mounted-restart-waiting").await?;
    assert_eq!(status, "success");
    assert!(
        records > 4,
        "waiting run did not resume its journal: {records}"
    );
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

    let foreign_project = "03400000-0000-4000-8000-000000000002";
    seed_mcp_project(&fx, "local", foreign_project).await?;
    let foreign = integration_router(&fx, &[]).layer(axum::middleware::map_request(
        move |mut request: Request<Body>| async move {
            request.headers_mut().insert("x-scarlett-project", header::HeaderValue::from_static(foreign_project));
            request
        },
    ));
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
