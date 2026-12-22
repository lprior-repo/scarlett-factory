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
        "SELECT title FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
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
        "SELECT title, metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(created_thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_thread.0, "Mounted renamed thread");
    assert_eq!(stored_thread.1["titlePinned"], true);

    let missing_thread_path = format!(
        "/api/agent-controller/code/sessions/{session_id}/threads/mounted-controllerstate-missing"
    );
    let (status, missing_thread) = send(
        &router,
        Method::PUT,
        &missing_thread_path,
        Some(json!({"title":"Must not be created"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_thread}");
    assert_eq!(missing_thread, json!({"error":"Thread not found"}));
    let missing_thread_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_threads WHERE id = 'mounted-controllerstate-missing'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(missing_thread_count, 0);

    let foreign_thread_id = "mounted-controllerstate-foreign";
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
           VALUES ($1,'other-resource','Foreign title','{}'::jsonb,now(),now())"#,
    )
    .bind(foreign_thread_id)
    .execute(&fx.pool)
    .await?;
    let (status, foreign_thread) = send(
        &router,
        Method::PUT,
        &format!(
            "/api/agent-controller/code/sessions/{session_id}/threads/{foreign_thread_id}"
        ),
        Some(json!({"title":"Must not rename foreign thread"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_thread}");
    assert_eq!(foreign_thread, json!({"error":"Thread not found"}));
    let foreign_title: String = sqlx::query_scalar("SELECT title FROM scarlett_threads WHERE id = $1")
        .bind(foreign_thread_id)
        .fetch_one(&fx.pool)
        .await?;
    assert_eq!(foreign_title, "Foreign title");

    let (status, missing_session) = send(
        &router,
        Method::PUT,
        "/api/agent-controller/code/sessions/mounted-controllerstate-missing-session/threads/mounted-controllerstate-missing",
        Some(json!({"title":"Must not rename"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_session}");
    assert_eq!(
        missing_session["error"],
        "No session \"mounted-controllerstate-missing-session\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    );

    Ok(())
}

#[tokio::test]
async fn controller_state_route_merges_supported_keys_rejects_unknown_and_skips_replay_writes()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "00000000-0000-4000-8000-00000000c102";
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

    sqlx::query(
        "UPDATE scarlett_threads SET metadata = metadata || '{\"preexisting\":\"keep\"}'::jsonb WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .execute(&fx.pool)
    .await?;
    let state_path = format!("/api/agent-controller/code/sessions/{session_id}/state");
    let state = json!({
        "thinkingLevel": "high",
        "notifications": "both",
        "permissionRules": {"tools": {"read": "allow"}},
        "observerModelId": "synthetic/observer",
        "reflectorModelId": "synthetic/reflector",
        "observerModelSelection": {"kind": "model", "modelId": "synthetic/observer"},
        "reflectorModelSelection": "auto",
        "observationThreshold": 42000,
        "reflectionThreshold": 54000,
        "cavemanObservations": false,
        "observeAttachments": ["image/*"],
        "subagentModelId": "synthetic/subagent-default",
        "subagentModelId_explore": "synthetic/explorer"
    });
    let (status, updated) = send(
        &router,
        Method::PUT,
        &state_path,
        Some(json!({"state":state})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated, json!({"ok":true}));

    let persisted_metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted_metadata["preexisting"], "keep");
    assert_eq!(persisted_metadata["thinkingLevel"], "high");
    assert_eq!(persisted_metadata["notifications"], "both");
    assert_eq!(persisted_metadata["permissionRules"], json!({"tools":{"read":"allow"}}));
    assert_eq!(persisted_metadata["observerModelId"], "synthetic/observer");
    assert_eq!(persisted_metadata["reflectorModelId"], "synthetic/reflector");
    assert_eq!(persisted_metadata["observerModelSelection"], json!({"kind":"model","modelId":"synthetic/observer"}));
    assert_eq!(persisted_metadata["reflectorModelSelection"], "auto");
    assert_eq!(persisted_metadata["observationThreshold"], 42000);
    assert_eq!(persisted_metadata["reflectionThreshold"], 54000);
    assert_eq!(persisted_metadata["cavemanObservations"], false);
    assert_eq!(persisted_metadata["observeAttachments"], json!(["image/*"]));
    assert_eq!(persisted_metadata["subagentModelId"], "synthetic/subagent-default");
    assert_eq!(persisted_metadata["subagentModelId_explore"], "synthetic/explorer");

    let legacy_session = format!("{session_id}-legacy");
    let legacy_thread = format!("{thread_id}-legacy");
    let (status, legacy_created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":legacy_session,"resourceId":"local","threadId":legacy_thread})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{legacy_created}");
    sqlx::query(
        "UPDATE scarlett_threads SET metadata = '[\"legacy-array-value\"]'::jsonb WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(&legacy_thread)
    .execute(&fx.pool)
    .await?;
    let (status, normalized) = send(
        &router,
        Method::PUT,
        &format!("/api/agent-controller/code/sessions/{legacy_session}/state"),
        Some(json!({"state":{"notifications":"bell"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{normalized}");
    let normalized_metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(legacy_thread)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(normalized_metadata, json!({"notifications":"bell"}));
    let timestamps_before_rejection: (chrono::NaiveDateTime, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT \"updatedAt\", \"updatedAtZ\" FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;

    let (status, rejected) = send(
        &router,
        Method::PUT,
        &state_path,
        Some(json!({"state":{"thinkingLevel":"low","unrecognizedControllerState":"must not persist"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    let timestamps_after_rejection: (chrono::NaiveDateTime, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT \"updatedAt\", \"updatedAtZ\" FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(timestamps_after_rejection, timestamps_before_rejection);

    let metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(metadata["preexisting"], "keep");
    assert_eq!(metadata["thinkingLevel"], "high");
    assert_eq!(metadata["notifications"], "both");
    assert_eq!(metadata["permissionRules"], json!({"tools":{"read":"allow"}}));
    assert_eq!(metadata["observerModelId"], "synthetic/observer");
    assert_eq!(metadata["reflectorModelId"], "synthetic/reflector");
    assert_eq!(metadata["observerModelSelection"], json!({"kind":"model","modelId":"synthetic/observer"}));
    assert_eq!(metadata["reflectorModelSelection"], "auto");
    assert_eq!(metadata["observationThreshold"], 42000);
    assert_eq!(metadata["reflectionThreshold"], 54000);
    assert_eq!(metadata["cavemanObservations"], false);
    assert_eq!(metadata["observeAttachments"], json!(["image/*"]));
    assert_eq!(metadata["subagentModelId"], "synthetic/subagent-default");
    assert_eq!(metadata["subagentModelId_explore"], "synthetic/explorer");
    assert!(metadata.get("unrecognizedControllerState").is_none());

    sqlx::query(
        "UPDATE scarlett_threads SET \"updatedAt\" = TIMESTAMP '2000-01-01 00:00:00', \"updatedAtZ\" = TIMESTAMPTZ '2000-01-01 00:00:00+00' WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .execute(&fx.pool)
    .await?;
    let (status, replayed) = send(
        &router,
        Method::PUT,
        &state_path,
        Some(json!({"state":state})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    let updated_at: chrono::NaiveDateTime = sqlx::query_scalar(
        "SELECT \"updatedAt\" FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    let updated_at_z: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT \"updatedAtZ\" FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        updated_at,
        chrono::NaiveDateTime::parse_from_str("2000-01-01 00:00:00", "%Y-%m-%d %H:%M:%S")?
    );
    assert_eq!(
        updated_at_z,
        chrono::DateTime::parse_from_rfc3339("2000-01-01T00:00:00Z")?.with_timezone(&chrono::Utc)
    );

    let (status, switched_thread) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        Some(json!({"title":"State transition target"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched_thread}");
    let switched_thread_id = switched_thread["id"]
        .as_str()
        .ok_or("thread creation omitted id")?;
    let (status, switched) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/thread"),
        Some(json!({"threadId":thread_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched}");
    let (status, switched_back) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/thread"),
        Some(json!({"threadId":switched_thread_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{switched_back}");
    let (status, after_transition) = send(
        &router,
        Method::PUT,
        &state_path,
        Some(json!({"state":{"thinkingLevel":"after-transition"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_transition}");
    let active_metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(switched_thread_id)
    .fetch_one(&fx.pool)
    .await?;
    let previous_metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = 'local'",
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(active_metadata["thinkingLevel"], "after-transition");
    assert_eq!(previous_metadata["thinkingLevel"], "high");

    let new_resource = session_id;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Controller state target', now(), now())",
    )
    .bind(new_resource)
    .execute(&fx.pool)
    .await?;
    let (status, resource_switched) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/resource"),
        Some(json!({"newResourceId":new_resource})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resource_switched}");
    let resource_thread = format!("{thread_id}-resource");
    let (status, resource_bound) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session_id,"threadId":resource_thread})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resource_bound}");
    let (status, resource_state) = send(
        &router,
        Method::PUT,
        &state_path,
        Some(json!({"state":{"notifications":"resource-switched"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resource_state}");
    let resource_metadata: Value = sqlx::query_scalar(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2",
    )
    .bind(&resource_thread)
    .bind(new_resource)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(resource_metadata["notifications"], "resource-switched");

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
        r#"DELETE FROM public.scarlett_workflow_runs
        WHERE workflow_name = 'agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_runs SET "threadId" = 'other-thread'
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
        r#"UPDATE public.scarlett_workflow_runs SET "threadId" = 'ts-glm-r1'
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
