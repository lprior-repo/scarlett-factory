use super::*;

#[tokio::test]
async fn controller_catalog_and_active_runs_are_served_by_the_mounted_router() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, catalog) = send(&router, Method::GET, "/api/agent-controller", None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(catalog["agentControllers"], json!([{"id":"code"}]));

    let (status, runs) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/active-runs",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{runs}");
    assert_eq!(runs["runs"], json!([]));

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/agent-controller/not-installed/active-runs",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing["error"],
        "agent controller \"not-installed\" not found"
    );
    Ok(())
}

#[tokio::test]
async fn controller_stream_serves_a_real_session_snapshot_and_rejects_missing_sessions()
-> TestResult {
    use futures_util::StreamExt as _;

    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "mounted-controllerrun-stream";
    let thread_id = "mounted-controllerrun-stream-thread";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["threadId"], thread_id);

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/agent-controller/code/sessions/mounted-controllerrun-absent/stream",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert!(
        missing["error"]
            .as_str()
            .is_some_and(|message| message.contains("mounted-controllerrun-absent"))
    );

    let request = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/api/agent-controller/code/sessions/{session_id}/stream"
        ))
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let response = timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");

    let mut chunks = response.into_body().into_data_stream();
    let event = timeout(Duration::from_secs(5), async {
        let mut wire = String::new();
        loop {
            let chunk = chunks
                .next()
                .await
                .ok_or("controller stream ended before its snapshot")??;
            wire.push_str(std::str::from_utf8(&chunk)?);
            if let Some(data) = wire.lines().find_map(|line| line.strip_prefix("data: ")) {
                if let Ok(value) = serde_json::from_str::<Value>(data) {
                    if value["type"] == "display_state_changed" {
                        return Ok::<_, Box<dyn std::error::Error>>(value);
                    }
                }
            }
        }
    })
    .await??;
    assert_eq!(event["displayState"]["isRunning"], false);
    assert_eq!(event["displayState"]["currentMessage"], Value::Null);
    drop(chunks);
    Ok(())
}

#[tokio::test]
async fn controller_abort_steer_and_follow_up_use_the_mounted_session_routes() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let session_id = "mounted-controllerrun-mutations";
    let thread_id = "mounted-controllerrun-mutations-thread";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["threadId"], thread_id);

    for (path, message) in [
        ("steer", "mounted steer payload"),
        ("follow-up", "mounted follow-up payload"),
    ] {
        let (status, accepted) = send(
            &router,
            Method::POST,
            &format!("/api/agent-controller/code/sessions/{session_id}/{path}"),
            Some(json!({"message":message,"requestContext":{"source":"mounted-test"}})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{path}: {accepted}");
        assert_eq!(accepted, json!({"ok":true}), "{path}");

        let (status, rejected) = send(
            &router,
            Method::POST,
            &format!("/api/agent-controller/code/sessions/{session_id}/{path}"),
            Some(json!({"message":7})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {rejected}");
        assert_eq!(rejected["issues"][0]["field"], "message", "{path}");
    }

    let (status, aborted) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/abort"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{aborted}");
    assert_eq!(aborted, json!({"ok":true}));

    let (status, missing) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions/mounted-controllerrun-absent/abort",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert!(
        missing["error"]
            .as_str()
            .is_some_and(|message| message.contains("mounted-controllerrun-absent"))
    );
    Ok(())
}
