use super::*;

const WORKFLOW: &str = "code-agent-input-processor";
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

#[tokio::test]
async fn push_workflow_start_executes_and_persists_registered_processor() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let (status, prepared) = send(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/create-run?runId=mounted-push-workflow-start"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    let event = json!({
        "id":"mounted-push-workflow-start",
        "type":"workflow.start",
        "runId":"mounted-push-workflow-start",
        "createdAt":"2026-06-01T12:00:00.000Z",
        "data":{
            "workflowId":WORKFLOW,
            "prevResult":{"status":"success","output":{"phase":"input","messages":[],"systemMessages":[]}},
            "resourceId":"attacker-controlled-resource",
            "requestContext":{"actor":"attacker-controlled-actor"}
        },
        "brokerMetadata":{"delivery":"push"}
    });
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/workflows/events",
        Some(json!({"event":event})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response, json!({"ok":true}));

    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/mounted-push-workflow-start"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "success");
    assert_eq!(
        detail["payload"],
        json!({"phase":"input","messages":[],"systemMessages":[]})
    );
    assert_eq!(detail["steps"][STEP_IDS[0]]["status"], "success");
    let (last_seq, stored_header, resource_id): (i32, sqlx::types::Json<Value>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "lastSeq", header, "resourceId" FROM public.scarlett_workflow_runs
               WHERE workflow_name = $1 AND run_id = $2"#,
        )
        .bind(WORKFLOW)
        .bind("mounted-push-workflow-start")
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(stored_header.0["stepExecutionPath"], json!(STEP_IDS));
    assert_eq!(stored_header.0["requestContext"], json!({}));
    assert_eq!(resource_id, None);

    let (status, duplicate) = send(
        &router,
        Method::POST,
        "/api/workflows/events",
        Some(json!({"event":event})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{duplicate}");
    assert_eq!(duplicate, json!({"ok":true}));
    let new_last_seq: i32 = sqlx::query_scalar(
        r#"SELECT "lastSeq" FROM public.scarlett_workflow_runs
           WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(WORKFLOW)
    .bind("mounted-push-workflow-start")
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        new_last_seq, last_seq,
        "redelivery does not repeat checkpoint writes"
    );
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header=header || '{\"scarlettEngine\":\"future\"}'::jsonb WHERE run_id='mounted-push-workflow-start'")
        .execute(&fx.pool).await?;
    let (status, reply) = send(
        &router,
        Method::POST,
        "/api/workflows/events",
        Some(json!({"event":event})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    Ok(())
}

#[tokio::test]
async fn push_event_rejects_a_live_run_owner() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let run_id = "mounted-push-owned-run";
    let (status, prepared) = send(
        &router,
        Method::POST,
        &format!("/api/workflows/{WORKFLOW}/create-run?runId={run_id}"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{prepared}");
    scarlett_runtime::pg::workflow_owner_leases::claim_run_ownership(
        &fx.pool,
        run_id,
        "mounted-push-owner",
        60_000,
        false,
        None,
    )
    .await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/workflows/events",
        Some(json!({"event":{
            "id":"mounted-push-owned-event",
            "type":"workflow.start",
            "runId":run_id,
            "createdAt":"2026-06-01T12:00:00.000Z",
            "data":{"workflowId":WORKFLOW,"prevResult":{"status":"success","output":{"phase":"input","messages":[]}}}
        }})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let stored_status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_status, "pending");
    Ok(())
}

#[tokio::test]
async fn push_event_rejects_invalid_timestamp_without_creating_run() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, _) = send(
        &router,
        Method::POST,
        "/api/workflows/events",
        Some(json!({"event":{
            "id":"bad-time",
            "type":"workflow.start",
            "runId":"mounted-push-invalid-time",
            "createdAt":"not-a-date",
            "data":{"workflowId":WORKFLOW}
        }})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = send(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/mounted-push-invalid-time"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn push_event_end_persists_results_and_rejects_unsupported_events() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    for run in [
        "mounted-push-end",
        "mounted-push-end-failed",
        "mounted-push-end-unsupported",
    ] {
        let (status, prepared) = send(
            &router,
            Method::POST,
            &format!("/api/workflows/{WORKFLOW}/create-run?runId={run}"),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{prepared}");
    }
    for (id, kind) in [
        ("mounted-push-end-suspend", "workflow.suspend"),
        ("mounted-push-end-resume", "workflow.resume"),
    ] {
        let (status, reply) = send(
            &router,
            Method::POST,
            "/api/workflows/events",
            Some(json!({"event":{
                "id":id,
                "type":kind,
                "runId":"mounted-push-end-unsupported",
                "createdAt":"2026-06-01T12:00:00.000Z",
                "data":{"workflowId":WORKFLOW}
            }})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    }
    for (run, event_id, prev_result, expected) in [
        (
            "mounted-push-end",
            "mounted-push-end-success",
            json!({"status":"success","output":{"phase":"done","messages":[]}}),
            "success",
        ),
        (
            "mounted-push-end-failed",
            "mounted-push-end-failure",
            json!({"status":"failed","error":{"message":"end failure"}}),
            "failed",
        ),
    ] {
        let (status, reply) = send(
            &router,
            Method::POST,
            "/api/workflows/events",
            Some(json!({"event":{
                "id":event_id,
                "type":"workflow.end",
                "runId":run,
                "createdAt":"2026-06-01T12:00:00.000Z",
                "data":{"workflowId":WORKFLOW,"prevResult":prev_result}
            }})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
        let (status, detail) = send(
            &router,
            Method::GET,
            &format!("/api/workflows/{WORKFLOW}/runs/{run}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["status"], expected);
        if expected == "success" {
            assert_eq!(detail["result"], json!({"phase":"done","messages":[]}));
        } else {
            assert_eq!(detail["error"]["message"], "end failure");
        }
    }
    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/mounted-push-end-unsupported"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "pending");

    let (status, reply) = send(
        &router,
        Method::POST,
        "/api/workflows/events",
        Some(json!({"event":{
            "id":"mounted-push-end-invalid",
            "type":"workflow.end",
            "runId":"mounted-push-end-unsupported",
            "createdAt":"2026-06-01T12:00:00.000Z",
            "data":{"workflowId":WORKFLOW,"prevResult":{"status":"running"}}
        }})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("/api/workflows/{WORKFLOW}/runs/mounted-push-end-unsupported"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "pending");
    Ok(())
}

#[tokio::test]
async fn broker_events_preserve_scope_and_cannot_replace_terminal_results() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;
    for (run, kind, expected) in [
        ("push-cancel", "workflow.cancel", "canceled"),
        ("push-fail", "workflow.fail", "failed"),
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/api/workflows/{WORKFLOW}/create-run?runId={run}"),
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut event = json!({"event":{
            "id":"action", "type":kind, "runId":run, "createdAt":"2026-06-01T12:00:00Z",
            "data":{"workflowId":WORKFLOW,"runId":"wrong-run","prevResult":{"status":"failed","error":{"message":"broker failure"}}}
        }});
        let path = "/api/workflows/events";
        assert_eq!(
            send(&router, Method::POST, path, Some(event.clone()))
                .await?
                .0,
            StatusCode::BAD_REQUEST
        );
        event["event"]["data"]["runId"] = json!(run);
        for (owner, code) in [("peer", StatusCode::FORBIDDEN), ("local", StatusCode::OK)] {
            sqlx::query(r#"UPDATE public.scarlett_workflow_runs SET "resourceId"=$1 WHERE run_id=$2 AND status='pending'"#)
                .bind(owner).bind(run).execute(&fx.pool).await?;
            let (status, reply) = send(&router, Method::POST, path, Some(event.clone())).await?;
            assert_eq!(status, code, "{reply}");
        }
        event["event"]["type"] = json!(if expected == "failed" {
            "workflow.cancel"
        } else {
            "workflow.fail"
        });
        assert_eq!(
            send(&router, Method::POST, path, Some(event)).await?.0,
            StatusCode::OK
        );
        let (status, header): (String, Value) = sqlx::query_as(
            "SELECT status, header FROM public.scarlett_workflow_runs WHERE run_id=$1",
        )
        .bind(run)
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(status, expected);
        if expected == "failed" {
            assert_eq!(header["error"]["message"], "broker failure");
        }
    }
    Ok(())
}
