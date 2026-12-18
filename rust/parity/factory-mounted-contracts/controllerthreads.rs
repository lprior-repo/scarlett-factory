use super::*;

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
