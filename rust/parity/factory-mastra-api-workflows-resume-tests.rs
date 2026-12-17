use axum::{Extension, response::Response};
use tokio::time::{Duration, timeout};

use super::super::super::factory_mastra_api_workflow_resume::fixture;
use super::{
    Body, Error, Method, Router, ServiceExt, StatusCode, Value, WORKFLOW, json, mounted_router,
    request, seed_run, to_bytes,
};

const INVALID_STEP: &str = "This workflow step \"bogus\" was not suspended. Available suspended steps: [processor:task-state]";

async fn post(router: &Router, path: &str, body: Value) -> Result<Response, Box<dyn Error>> {
    let request = axum::http::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    Ok(timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??)
}

async fn frames(response: Response) -> Result<Vec<Value>, Box<dyn Error>> {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/plain");
    let bytes = timeout(Duration::from_secs(5), to_bytes(response.into_body(), 65_536)).await??;
    assert_eq!(bytes.last(), Some(&0x1e));
    Ok(bytes[..bytes.len() - 1].split(|byte| *byte == 0x1e)
        .map(serde_json::from_slice).collect::<Result<_, _>>()?)
}

fn assert_rejected_stream(events: &[Value], run_id: &str, message: &str) {
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["type"], "workflow-start");
    assert_eq!(events[0]["runId"], run_id);
    assert_eq!(events[1]["type"], "workflow-finish");
    assert_eq!(events[1]["runId"], run_id);
    let finish = &events[1]["payload"];
    assert_eq!(finish["workflowStatus"], "failed");
    assert_eq!(finish["metadata"]["errorMessage"], message);
    assert!(finish["metadata"]["error"].is_object());
    assert_eq!(finish["output"], json!({"usage": {}}));
    assert!(finish.get("finalWorkflowResult").is_none());
}

async fn insert_snapshot(pool: &sqlx::PgPool, workflow: &str, snapshot: &Value) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_workflow_snapshot
           (workflow_name, run_id, snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, '2025-01-02', '2025-01-02', '2025-01-02', '2025-01-02')"#,
    )
    .bind(workflow)
    .bind(snapshot["runId"].as_str())
    .bind(snapshot)
    .execute(pool)
    .await?;
    Ok(())
}

async fn read_snapshot(pool: &sqlx::PgPool, workflow: &str, run_id: &str) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar("SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow).bind(run_id).fetch_one(pool).await
}

#[tokio::test]
async fn processor_resume_rejects_unselected_step_and_preserves_nonpersisting_policy() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "oracle-suspended-run";
    let snapshot = json!({
        "runId": run_id, "status": "suspended", "timestamp": "2025-01-02T03:04:05.678Z",
        "value": {}, "serializedStepGraph": [], "activePaths": [],
        "activeStepsPath": {"processor:task-state": [0]},
        "suspendedPaths": {"processor:task-state": [0]},
        "context": {"input": {"seed": "suspended"}, "processor:task-state": {
            "status": "suspended", "startedAt": 1735787045678_i64, "payload": {},
            "suspendPayload": {"reason": "oracle"}
        }}
    });
    insert_snapshot(&pool, WORKFLOW, &snapshot).await?;
    let resume = format!("/api/workflows/{WORKFLOW}/resume-async?runId={run_id}");
    let resume_stream = format!("/api/workflows/{WORKFLOW}/resume-stream?runId={run_id}");

    let invalid = json!({"step": "bogus", "resumeData": {"ok": true}});
    let (status, error) = request(&router, Method::POST, &resume, Some(invalid.clone())).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(error, json!({"error": INVALID_STEP}));
    let events = frames(post(&router, &resume_stream, invalid).await?).await?;
    assert_rejected_stream(&events, run_id, INVALID_STEP);
    assert_eq!(read_snapshot(&pool, WORKFLOW, run_id).await?, snapshot);

    let (status, result) = request(&router, Method::POST, &resume, Some(json!({"step": ["processor:task-state"], "resumeData": {"ok": true}}))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["status"], "success");
    assert_eq!(result["input"], json!({"seed": "suspended"}));
    assert_eq!(result["steps"]["processor:task-state"]["payload"], json!({}));
    assert_eq!(result["steps"]["processor:task-state"]["startedAt"], 1735787045678_i64);
    assert_eq!(result["steps"]["processor:task-state"]["resumePayload"], json!({"ok": true}));
    assert_eq!(result["result"], json!({}));
    let events = frames(post(&router, &resume_stream, json!({})).await?).await?;
    assert_eq!(events.len(), 20);
    assert_eq!(events[1]["payload"]["id"], "processor:task-state");
    assert_ne!(events[1]["payload"]["startedAt"], 1735787045678_i64);
    assert!(events[1]["payload"].get("resumedAt").is_none());
    assert_eq!(events[19]["payload"]["finalWorkflowResult"], json!({}));
    assert_eq!(read_snapshot(&pool, WORKFLOW, run_id).await?, snapshot);

    let mut broken_input = snapshot.clone();
    let failed_id = "resume-processor-step-failure";
    broken_input["runId"] = json!(failed_id);
    broken_input["context"]["processor:task-state"]["payload"] = json!({"phase": "input"});
    insert_snapshot(&pool, WORKFLOW, &broken_input).await?;
    let events = frames(
        post(
            &router,
            &format!("/api/workflows/{WORKFLOW}/resume-stream?runId={failed_id}"),
            json!({"resumeData": {"ok": true}}),
        )
        .await?,
    )
    .await?;
    assert_eq!(events.len(), 4);
    assert_eq!(events[1]["payload"]["id"], "processor:task-state");
    assert_eq!(events[2]["type"], "workflow-step-result");
    assert_eq!(events[2]["payload"]["status"], "failed");
    assert_eq!(events[2]["payload"]["error"]["code"], "PROCESSOR_MISSING_MESSAGE_LIST");
    assert_eq!(events[3]["payload"]["workflowStatus"], "failed");
    assert!(events[3]["payload"].get("finalWorkflowResult").is_none());
    assert_eq!(read_snapshot(&pool, WORKFLOW, failed_id).await?, broken_input);

    let mut misplaced = snapshot;
    let run_id = "resume-misplaced-processor-step";
    misplaced["runId"] = json!(run_id);
    misplaced["suspendedPaths"]["processor:task-state"] = json!([1]);
    insert_snapshot(&pool, WORKFLOW, &misplaced).await?;
    let (status, error) = request(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/resume-async?runId={run_id}"),
        Some(json!({})),
    ).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(error, json!({"error": "Suspended step \"processor:task-state\" does not match the registered workflow graph"}));
    assert_eq!(read_snapshot(&pool, WORKFLOW, run_id).await?, misplaced);
    Ok(())
}

#[tokio::test]
async fn terminal_resume_stream_opens_then_reports_failed_finish() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "resume-terminal";
    seed_run(&pool, WORKFLOW, run_id, "success").await?;
    let original = read_snapshot(&pool, WORKFLOW, run_id).await?;
    let path = format!("/api/workflows/{WORKFLOW}/resume-stream?runId={run_id}");

    let response = post(&router, &path, json!({"step": 3})).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let events = frames(post(&router, &path, json!({})).await?).await?;
    assert_rejected_stream(&events, run_id, "This workflow run was not suspended");
    assert_eq!(events[1]["payload"]["metadata"]["error"]["code"], "WORKFLOW_RUN_NOT_SUSPENDED");
    assert_eq!(read_snapshot(&pool, WORKFLOW, run_id).await?, original);
    Ok(())
}

#[tokio::test]
async fn persistent_resume_has_one_claim_winner_streams_real_steps_and_settles() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "resume-persistent-race";
    let checkpoint = fixture::suspend(run_id);
    assert_eq!(checkpoint["status"], "suspended");
    assert_eq!(checkpoint["context"][fixture::CHECKPOINT]["suspendPayload"], json!({"bonus": 7}));
    insert_snapshot(&pool, fixture::ID, &checkpoint).await?;
    let base = format!("/api/workflows/{}", fixture::ID);
    let stream = format!("{base}/resume-stream?runId={run_id}");
    let awaited = format!("{base}/resume-async?runId={run_id}");
    let run = format!("{base}/runs/{run_id}");
    let (status, error) = request(
        &router,
        Method::POST,
        &awaited,
        Some(json!({"resumeData": {"amount": 5}})),
    ).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error, json!({"error": "Workflow not found"}));
    let router = router.layer(Extension(fixture::Registration));

    let (status, error) = request(&router, Method::POST, &awaited, Some(json!({"resumeData": {"amount": -1}}))).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(error["error"], "Invalid resume data: expected amount between 0 and 99");
    assert_eq!(read_snapshot(&pool, fixture::ID, run_id).await?, checkpoint);

    let mut lock = pool.begin().await?;
    sqlx::query("SELECT run_id FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE")
        .bind(fixture::ID).bind(run_id).fetch_one(&mut *lock).await?;
    let resume = json!({"resumeData": {"amount": 5}, "requestContext": {"boost": 3}});
    let first = post(&router, &stream, resume.clone()).await?;
    let second = post(&router, &stream, resume).await?;
    let observer = post(&router, &format!("{base}/observe?runId={run_id}&offset=1"), json!({})).await?;
    lock.commit().await?;
    let (first, second, observed) = tokio::try_join!(frames(first), frames(second), frames(observer))?;
    assert_eq!(observed, first[1..]);
    let (winner, loser) = if first.last().is_some_and(|event| event["payload"]["workflowStatus"] == "success") { (first, second) } else { (second, first) };
    assert_rejected_stream(&loser, run_id, "This suspended workflow run was already resumed by another caller");
    assert_eq!(winner.len(), 6);
    assert_eq!(winner[1]["type"], "workflow-step-start");
    assert_eq!(winner[1]["payload"]["id"], fixture::CHECKPOINT);
    assert_eq!(winner[2]["type"], "workflow-step-result");
    assert_eq!(winner[2]["payload"]["stepCallId"], winner[1]["payload"]["stepCallId"]);
    assert_eq!(winner[2]["payload"]["output"], json!({"subtotal": 28}));
    assert_eq!(winner[3]["payload"]["id"], fixture::DOWNSTREAM);
    assert_eq!(winner[3]["payload"]["payload"], json!({"subtotal": 28}));
    assert_eq!(winner[4]["payload"]["output"], json!({"total": 56}));
    assert_eq!(winner[5]["payload"]["finalWorkflowResult"], json!({"total": 56}));

    let (status, fresh) = request(&router, Method::GET, &run, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fresh["status"], "success");
    assert_eq!(fresh["result"], json!({"total": 56}));
    assert_eq!(fresh["steps"][fixture::DOWNSTREAM]["output"], json!({"total": 56}));
    assert_ne!(fresh["updatedAt"], fresh["createdAt"]);
    let settled = read_snapshot(&pool, fixture::ID, run_id).await?;
    assert_eq!(settled["value"], json!({"resumed": 1}));
    assert_eq!(settled["suspendedPaths"], json!({}));
    assert_eq!(settled["activePaths"], json!([2]));
    assert_eq!(settled["context"][fixture::CHECKPOINT]["resumePayload"], json!({"amount": 5}));
    assert_eq!(settled["context"][fixture::CHECKPOINT]["status"], "success");
    assert_eq!(settled["context"][fixture::CHECKPOINT]["startedAt"], checkpoint["context"][fixture::CHECKPOINT]["startedAt"]);

    let (status, error) = request(&router, Method::POST, &awaited, Some(json!({"resumeData": {"amount": 9}}))).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["code"], "WORKFLOW_RUN_NOT_SUSPENDED");
    assert_eq!(read_snapshot(&pool, fixture::ID, run_id).await?, settled);
    Ok(())
}

#[tokio::test]
async fn awaited_resume_can_replace_suspension_and_stream_continues_that_checkpoint() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let router = router.layer(Extension(fixture::Registration));
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "resume-persistent-resuspend";
    insert_snapshot(&pool, fixture::ID, &fixture::suspend(run_id)).await?;
    let base = format!("/api/workflows/{}", fixture::ID);
    let (status, result) = request(&router, Method::POST, &format!("{base}/resume-async?runId={run_id}"), Some(json!({"step": fixture::CHECKPOINT, "resumeData": {"amount": 0}}))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["status"], "suspended");
    assert_eq!(result["suspended"], json!([[fixture::CHECKPOINT]]));
    assert_eq!(result["suspendPayload"][fixture::CHECKPOINT], json!({"bonus": 8}));
    assert!(result["steps"].get(fixture::DOWNSTREAM).is_none());
    let snapshot = read_snapshot(&pool, fixture::ID, run_id).await?;
    assert_eq!(snapshot["status"], "suspended");
    assert_eq!(snapshot["suspendedPaths"][fixture::CHECKPOINT], json!([1]));
    assert_eq!(snapshot["context"][fixture::CHECKPOINT]["suspendPayload"], json!({"bonus": 8}));
    assert_eq!(snapshot["value"]["resumed"], 1);

    let stream = format!("{base}/resume-stream?runId={run_id}");
    let mut lock = pool.begin().await?;
    sqlx::query(
        r#"UPDATE mastra_workflow_snapshot
              SET snapshot = jsonb_set(snapshot, '{context,checkpoint,suspendPayload,bonus}', '9')
            WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(fixture::ID)
    .bind(run_id)
    .execute(&mut *lock)
    .await?;
    let stale = post(&router, &stream, json!({"resumeData": {"amount": 8}})).await?;
    lock.commit().await?;
    let stale = frames(stale).await?;
    assert_rejected_stream(
        &stale,
        run_id,
        "This suspended workflow run was already resumed by another caller",
    );
    let revised = read_snapshot(&pool, fixture::ID, run_id).await?;
    assert_eq!(revised["status"], "suspended");
    assert_eq!(revised["value"]["resumed"], 1);

    let response = post(&router, &stream, json!({"resumeData": {"amount": 8}})).await?;
    let events = frames(response).await?;
    assert_eq!(events[5]["payload"]["finalWorkflowResult"], json!({"total": 64}));
    let observed = frames(post(&router, &format!("{base}/observe?runId={run_id}&offset=5"), json!({})).await?).await?;
    assert_eq!(observed, events[3..]);
    let settled = read_snapshot(&pool, fixture::ID, run_id).await?;
    assert_eq!(settled["status"], "success");
    assert_eq!(settled["result"], json!({"total": 64}));
    assert_eq!(settled["value"]["resumed"], 2);
    assert_eq!(settled["suspendedPaths"], json!({}));
    Ok(())
}

#[tokio::test]
async fn resume_stream_settles_failed_step_after_client_disconnect() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let router = router.layer(Extension(fixture::Registration));
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let run_id = "resume-persistent-failure";
    insert_snapshot(&pool, fixture::ID, &fixture::suspend(run_id)).await?;
    let base = format!("/api/workflows/{}", fixture::ID);
    let response = post(
        &router,
        &format!("{base}/resume-stream?runId={run_id}"),
        json!({"resumeData": {"amount": 7}}),
    ).await?;
    assert_eq!(response.status(), StatusCode::OK);
    drop(response);
    let events = frames(post(&router, &format!("{base}/observe?runId={run_id}&offset=3"), json!({})).await?).await?;
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["type"], "workflow-step-result");
    assert_eq!(events[1]["payload"]["id"], fixture::DOWNSTREAM);
    assert_eq!(events[1]["payload"]["status"], "failed");
    let error = json!({"message": "Downstream rejected subtotal 29"});
    assert_eq!(events[1]["payload"]["error"], error);
    assert_eq!(events[2]["type"], "workflow-finish");
    assert_eq!(events[2]["payload"]["workflowStatus"], "failed");
    assert!(events[2]["payload"].get("finalWorkflowResult").is_none());
    let settled = read_snapshot(&pool, fixture::ID, run_id).await?;
    assert_eq!(settled["status"], "failed");
    assert_eq!(settled["error"], error);
    assert_eq!(settled["suspendedPaths"], json!({}));
    Ok(())
}

#[tokio::test]
async fn no_wait_routes_dispatch_continuation_and_persist_failure_or_success() -> Result<(), Box<dyn Error>> {
    let (db, router) = mounted_router().await?;
    let router = router.layer(Extension(fixture::Registration));
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    for (route, amount, expected) in [("resume", 7, "failed"), ("resume-no-wait", 8, "success")] {
        let checkpoint = fixture::suspend(route);
        insert_snapshot(&pool, fixture::ID, &checkpoint).await?;
        let mut lock = pool.begin().await?;
        sqlx::query("SELECT run_id FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE")
            .bind(fixture::ID).bind(route).fetch_one(&mut *lock).await?;
        let path = format!("/api/workflows/{}/{route}?runId={route}", fixture::ID);
        let (status, ack) = timeout(Duration::from_secs(5), request(&router, Method::POST, &path, Some(json!({"resumeData": {"amount": amount}})))).await??;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ack, if route == "resume" { json!({"message": "Workflow run resumed"}) } else { json!({"runId": route}) });
        lock.commit().await?;
        let settled = timeout(Duration::from_secs(5), async {
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            loop {
                tick.tick().await;
                let snapshot = read_snapshot(&pool, fixture::ID, route).await?;
                if snapshot["status"] == expected {
                    return Ok::<_, sqlx::Error>(snapshot);
                }
            }
        }).await??;
        assert_eq!(settled["suspendedPaths"], json!({}));
        assert_eq!(settled["value"], json!({"resumed": 1}));
        if expected == "failed" {
            assert_eq!(settled["error"], json!({"message": "Downstream rejected subtotal 29"}));
            assert!(settled.get("result").is_none());
        } else {
            assert_eq!(settled["result"], json!({"total": 60}));
        }
    }
    Ok(())
}
