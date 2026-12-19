use super::*;

#[tokio::test]
async fn controller_thread_routes_create_switch_rename_and_read_back() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "mounted-controllerstate-session";
    let source_id = "mounted-controllerstate-source";

    let (status, created_session) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({
            "sessionId": session_id,
            "resourceId": "local",
            "threadId": source_id
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created_session}");
    assert_eq!(created_session["threadId"], source_id);

    let (status, created_thread) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        Some(json!({"title":"Mounted created thread"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created_thread}");
    assert_eq!(created_thread["title"], "Mounted created thread");
    assert_eq!(created_thread["resourceId"], "local");
    let created_thread_id = created_thread["id"]
        .as_str()
        .ok_or("thread creation omitted id")?;
    assert_ne!(created_thread_id, source_id);
    let stored_created_title: String = sqlx::query_scalar(
        "SELECT title FROM mastra_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(created_thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_created_title, "Mounted created thread");

    let (status, switched) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/thread"),
        Some(json!({"threadId":source_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    assert_eq!(switched, json!({"ok":true}));
    let (status, source_session) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{source_session}");
    assert_eq!(source_session["threadId"], source_id);

    let (status, switched_back) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/thread"),
        Some(json!({"threadId":created_thread_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched_back}");
    let (status, active_session) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{active_session}");
    assert_eq!(active_session["threadId"], created_thread_id);

    let (status, renamed) = send(
        &router,
        Method::PUT,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{created_thread_id}"),
        Some(json!({"title":"Mounted renamed thread"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed, json!({"ok":true}));
    let stored_thread: (String, Value) = sqlx::query_as(
        "SELECT title, metadata FROM mastra_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(created_thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_thread.0, "Mounted renamed thread");
    assert_eq!(stored_thread.1["titlePinned"], true);

    Ok(())
}

#[tokio::test]
async fn controller_state_route_persists_supported_keys_and_ignores_unknown_keys() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "mounted-controllerstate-state-session";
    let thread_id = "mounted-controllerstate-state-thread";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({
            "sessionId": session_id,
            "resourceId": "local",
            "threadId": thread_id
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, updated) = send(
        &router,
        Method::PUT,
        &format!("/api/agent-controller/code/sessions/{session_id}/state"),
        Some(json!({
            "state": {
                "thinkingLevel": "high",
                "observerModelId": "synthetic/observer",
                "unrecognizedControllerState": "must not persist"
            }
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated, json!({"ok":true}));

    let metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM mastra_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(metadata["thinkingLevel"], "high");
    assert_eq!(metadata["observerModelId"], "synthetic/observer");
    assert!(metadata.get("unrecognizedControllerState").is_none());

    Ok(())
}

#[tokio::test]
async fn controller_tool_routes_report_absent_approval_and_consume_restored_suspension()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let fixture = include_str!(
        "../../../../../rust/parity/sql/factory-controller-tool-suspension-glm-fixtures.sql"
    )
    .replacen(
        "\\ir ../project-storage-fixtures.sql",
        include_str!("../../../../../rust/parity/project-storage-fixtures.sql"),
        1,
    );
    sqlx::raw_sql(&fixture).execute(&fx.pool).await?;
    let run_id = "ts-glm-r1-run-1";
    let tool_call_id = "ts-glm-call-1";
    let mut steps = serde_json::Map::new();
    steps.insert(
        "input".to_owned(),
        json!({
            "agentId":"code-agent",
            "messageListState":{"memoryInfo":{"threadId":"ts-glm-r1","resourceId":"local"}}
        }),
    );
    steps.insert(
        "step-1".to_owned(),
        json!({
            "status":"suspended",
            "suspendPayload":{
                "toolCallId":tool_call_id,
                "toolName":"ask_user",
                "__agentId":"code-agent",
                "__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-r1","resourceId":"local"}}}
            }
        }),
    );
    let header = json!({
        "runId":run_id,
        "status":"suspended",
        "resumeLabels":{"ts-glm-call-1":{"stepId":"step-1"}},
        "activePaths":[0],
        "activeStepsPath":{"step-1":[0]},
        "serializedStepGraph":[{"type":"step","step":{"id":"step-1","component":"AGENT","canSuspend":true}}]
    });
    scarlett_runtime::pg::workflow_run_checkpoints::write_workflow_run_checkpoint(
        &fx.pool,
        scarlett_runtime::pg::workflow_run_checkpoints::WorkflowRunCheckpointRequest {
            workflow_name: "durable-agentic-loop",
            run_id,
            resource_id: Some("local"),
            thread_id: Some("ts-glm-r1"),
            header: &header,
            steps: &steps,
            state: Some(&json!({})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("suspended controller run checkpoint was not written")?;

    let session_id = "ts-glm-r1";

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({
            "sessionId": session_id,
            "resourceId": "local",
            "threadId": "ts-glm-r1"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, approval) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/tool-approval"),
        Some(json!({"toolCallId":"not-armed-call","approved":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{approval}");
    assert_eq!(approval, json!({"ok":false,"reason":"not_pending"}));

    let suspension = json!({
        "toolCallId":"ts-glm-call-1",
        "runId":"ts-glm-r1-run-1",
        "resumeData":"synthetic resume answer"
    });
    sqlx::query(
        r#"DELETE FROM public.mastra_workflow_runs
        WHERE workflow_name = 'agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"UPDATE public.mastra_workflow_runs SET "threadId" = 'other-thread'
        WHERE workflow_name = 'durable-agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
    )
    .execute(&fx.pool)
    .await?;
    let (status, wrong_thread) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/tool-suspension"),
        Some(suspension.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{wrong_thread}");
    assert_eq!(
        wrong_thread,
        json!({"ok":false,"reason":"no_pending_suspension"})
    );

    sqlx::query(
        r#"UPDATE public.mastra_workflow_runs SET "threadId" = 'ts-glm-r1'
        WHERE workflow_name = 'durable-agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
    )
    .execute(&fx.pool)
    .await?;
    let (status, resumed) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/tool-suspension"),
        Some(suspension.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed, json!({"ok":true}));

    let (status, duplicate_resume) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/tool-suspension"),
        Some(suspension),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{duplicate_resume}");
    assert_eq!(
        duplicate_resume,
        json!({"ok":false,"reason":"no_pending_suspension"})
    );

    Ok(())
}
