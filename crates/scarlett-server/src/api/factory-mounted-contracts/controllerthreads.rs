use super::*;

#[tokio::test]
async fn workspace_draft_resumes_before_its_first_message() -> TestResult {
    let fx = fixture().await?;
    let project = "00000000-0000-4000-8000-000000000092";
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Workspace draft', 'factory', now(), now())")
        .bind(project).execute(&fx.pool).await?;
    let thread = "new-workspace-thread";
    let (status, started) = send(
        &catalog_router(&fx),
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":project,"threadId":thread})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let (status, resumed) = send(
        &catalog_router(&fx),
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{project}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["threadId"], thread);
    assert_eq!(resumed["resourceId"], project);
    let request = Request::builder()
        .uri(format!(
            "/api/agent-controller/code/sessions/{project}/stream"
        ))
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let stream = timeout(Duration::from_secs(5), catalog_router(&fx).oneshot(request)).await??;
    assert_eq!(stream.status(), StatusCode::OK);
    assert_eq!(stream.headers()[header::CONTENT_TYPE], "text/event-stream");
    Ok(())
}

#[tokio::test]
async fn explicit_model_choices_are_independent_across_cloned_threads() -> TestResult {
    const PROJECT: &str = "00000000-0000-4000-8000-000000000091";
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Thread selection', 'factory', now(), now())")
        .bind(PROJECT).execute(&fx.pool).await?;
    let path = format!("/api/agent-controller/code/sessions/{PROJECT}");
    let source = "mounted-controllerthreads-model-source";
    let (status, started) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":PROJECT,"resourceId":PROJECT,"threadId":source})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let selection = |thread: &str, model: &str| {
        json!({
            "resourceId":PROJECT, "sessionId":PROJECT, "threadId":thread,
            "selection":{"kind":"model", "modelId":model, "thinkingLevel":"low"}
        })
    };
    let first = "local-5090/qwen4-35b-a3b";
    let second = "local-3090/qwen4-35b-a3b";
    let (status, saved) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(selection(source, first)),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("{path}/threads/clone"),
        Some(json!({"sourceThreadId":source})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    let copy = cloned["id"].as_str().ok_or("clone response omitted id")?;
    let (status, saved) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(selection(copy, second)),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, rejected) = send(
        &router,
        Method::PUT,
        "/web/config/session-model",
        Some(selection(source, second)),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{rejected}");
    assert_eq!(rejected["error"], "session_thread_mismatch");
    for (thread, model) in [(source, first), (copy, second)] {
        let (status, switched) = send(
            &router,
            Method::POST,
            &format!("{path}/thread"),
            Some(json!({"threadId":thread})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{switched}");
        let (status, state) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{state}");
        assert_eq!(state["threadId"], thread);
        assert_eq!(state["modelId"], model);
    }
    Ok(())
}

#[tokio::test]
async fn controller_thread_clone_owner_delete_and_relist_lifecycle() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "mounted-controllerthreads-session";
    let source_id = "mounted-controllerthreads-source";

    let (status, created) = send(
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
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["threadId"], source_id);

    let (status, cloned) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/clone"),
        Some(json!({
            "sourceThreadId": source_id,
            "title": "Mounted conversation copy"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cloned}");
    assert_eq!(cloned["title"], "Mounted conversation copy");
    assert_eq!(cloned["resourceId"], "local");
    let clone_id = cloned["id"].as_str().ok_or("clone response omitted id")?;
    assert_ne!(clone_id, source_id);

    let (status, listed) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["threads"].as_array().map(Vec::len), Some(2));
    let mut thread_ids = listed["threads"]
        .as_array()
        .ok_or("thread list omitted threads")?
        .iter()
        .filter_map(|thread| thread["id"].as_str())
        .collect::<Vec<_>>();
    thread_ids.sort_unstable();
    let mut expected_ids = [source_id, clone_id];
    expected_ids.sort_unstable();
    assert_eq!(thread_ids.as_slice(), expected_ids.as_slice());
    assert!(
        listed["threads"]
            .as_array()
            .and_then(|threads| threads.iter().find(|thread| thread["id"] == clone_id))
            .is_some_and(|thread| thread["title"] == "Mounted conversation copy")
    );

    let (status, owner) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{source_id}/owner"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{owner}");
    assert_eq!(owner, json!({"ok": true, "ownerId": "local"}));
    let stored_metadata: Value =
        sqlx::query_scalar(r#"SELECT metadata FROM mastra_threads WHERE id = $1"#)
            .bind(source_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(stored_metadata["ownerId"], "local");
    let cloned_metadata: Value =
        sqlx::query_scalar(r#"SELECT metadata FROM mastra_threads WHERE id = $1"#)
            .bind(clone_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(cloned_metadata["ownerId"], "mastra-code");
    assert_eq!(cloned_metadata["factorySessionId"], session_id);
    assert_eq!(cloned_metadata["clone"]["sourceThreadId"], source_id);

    let (status, default_clone) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/clone"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{default_clone}");
    assert_eq!(default_clone["title"], "Clone of Mounted conversation copy");
    let default_clone_id = default_clone["id"]
        .as_str()
        .ok_or("default clone omitted id")?;
    let default_clone_metadata: Value =
        sqlx::query_scalar(r#"SELECT metadata FROM mastra_threads WHERE id = $1"#)
            .bind(default_clone_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(default_clone_metadata["clone"]["sourceThreadId"], clone_id);

    let (status, deleted_source) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{source_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_source}");
    assert_eq!(deleted_source, json!({"ok": true}));
    let (status, remaining) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{remaining}");
    assert_eq!(remaining["threads"].as_array().map(Vec::len), Some(2));
    assert!(
        remaining["threads"]
            .as_array()
            .is_some_and(|threads| threads.iter().any(|thread| thread["id"] == clone_id))
    );
    assert!(remaining["threads"].as_array().is_some_and(|threads| {
        threads
            .iter()
            .any(|thread| thread["id"] == default_clone_id)
    }));

    let (status, deleted_clone) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{default_clone_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_clone}");
    assert_eq!(deleted_clone, json!({"ok": true}));
    let (status, remaining_clone) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{remaining_clone}");
    assert_eq!(remaining_clone["threads"].as_array().map(Vec::len), Some(1));
    assert_eq!(remaining_clone["threads"][0]["id"], clone_id);

    let (status, deleted_active_clone) = send(
        &router,
        Method::DELETE,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads/{clone_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted_active_clone}");
    let (status, empty) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{session_id}/threads"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["threads"], json!([]));

    Ok(())
}
