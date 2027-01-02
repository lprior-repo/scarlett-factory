use super::*;

#[tokio::test]
async fn mounted_abort_cancels_an_in_flight_controller_turn() -> TestResult {
    use axum::{Extension, Router, routing::post};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    let fx = fixture().await?;
    let session_id = "mounted-controller-abort-active";
    let thread_id = session_id;
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&requests);
    let entered_tx = Arc::new(std::sync::Mutex::new(Some(entered_tx)));
    let provider = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let observed = Arc::clone(&observed);
            let entered_tx = Arc::clone(&entered_tx);
            async move {
                observed.fetch_add(1, Ordering::SeqCst);
                if let Some(sender) = entered_tx.lock().unwrap().take() {
                    let _ = sender.send(());
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
                (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"choices\":[{\"delta\":{\"content\":\"late\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let provider_url = format!("http://{}/v1", listener.local_addr()?);
    let provider_server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    let (stop, shutdown) = tokio::sync::watch::channel(false);
    let mut dispatch = crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown);
    dispatch.turns = Arc::new(
        crate::units::agent_controller::TurnRuntime::for_test_provider(
            fx.pool.clone(),
            Arc::clone(&dispatch.live_runs),
            provider_url,
        ),
    );
    let live_runs = Arc::clone(&dispatch.live_runs);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::clone(&dispatch.wake),
        crate::units::Original::Disabled,
        dispatch,
    )
    .layer(Extension(stop));

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":session_id,"resourceId":"local","threadId":thread_id})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, accepted) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/messages"),
        Some(json!({"message":"wait for provider"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    tokio::time::timeout(Duration::from_secs(2), entered_rx).await??;
    let (status, aborted) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{session_id}/abort"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{aborted}");
    tokio::time::timeout(Duration::from_secs(2), async {
        while live_runs.blocking_run_on(thread_id).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    provider_server.abort();
    Ok(())
}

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
async fn active_runs_include_visible_live_run_identity_and_exclude_unowned_threads() -> TestResult {
    let fx = fixture().await?;
    let run_id = "mounted-controllerrun-live-run";
    let thread_id = "mounted-controllerrun-live-thread";
    let unowned_run_id = "mounted-controllerrun-unowned-run";
    let unowned_thread_id = "mounted-controllerrun-unowned-thread";
    let resource_id = "00000000-0000-4000-8000-000000000093";
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Active runs fixture', now(), now())",
    )
    .bind(resource_id)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", org_id, project_id)
           VALUES ($1, $3, 'Active run fixture', jsonb_build_object('ownerId', 'local'), now(), now(), 'local', $3::text::uuid),
                  ($2, $3, 'Unowned run fixture', jsonb_build_object('ownerId', 'other-user'), now(), now(), 'local', $3::text::uuid)"#,
    )
    .bind(thread_id)
    .bind(unowned_thread_id)
    .bind(resource_id)
    .execute(&fx.pool)
    .await?;

    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.native_features = true;
    let (_shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown_rx);
    runtime.live_runs.register_run(thread_id, run_id, true);
    runtime
        .live_runs
        .register_run(unowned_thread_id, unowned_run_id, true);
    let router = crate::units::router(
        storage,
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );

    let (status, _, response) = raw_project(
        &router,
        Method::GET,
        "/api/agent-controller/code/active-runs",
        Some(resource_id),
        None,
    )
    .await?;
    let response: Value = serde_json::from_slice(&response)?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(
        response["runs"],
        json!([{"runId":run_id,"resourceId":resource_id,"threadId":thread_id}])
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
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(format!(
            "/api/agent-controller/code/sessions/{session_id}/stream"
        ))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", V1_PROJECT)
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

    let mut previous = None;
    for _ in 0..2 {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::GET)
            .uri(format!(
                "/api/agent-controller/code/sessions/{session_id}/stream?approvalInstance=true"
            ))
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header("x-scarlett-project", V1_PROJECT)
            .body(Body::empty())?;
        let response = timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??;
        assert_eq!(response.status(), StatusCode::OK);
        let mut chunks = response.into_body().into_data_stream();
        let wire = timeout(Duration::from_secs(5), async {
            let mut wire = String::new();
            while !wire.contains("event: approval-instance\n") || !wire.ends_with("\n\n") {
                let chunk = chunks.next().await.ok_or("missing approval instance")??;
                wire.push_str(std::str::from_utf8(&chunk)?);
            }
            Ok::<_, Box<dyn std::error::Error>>(wire)
        })
        .await??;
        let (snapshot, instance) = wire
            .split_once("event: approval-instance\ndata: ")
            .ok_or("missing approval instance frame")?;
        assert!(snapshot.contains("\"type\":\"display_state_changed\""));
        let id: String = serde_json::from_str(instance.trim())?;
        uuid::Uuid::parse_str(&id)?;
        if let Some(previous) = &previous {
            assert_eq!(&id, previous);
        } else {
            previous = Some(id);
        }
    }
    Ok(())
}

#[tokio::test]
async fn controller_abort_steer_and_follow_up_use_the_mounted_session_routes() -> TestResult {
    let fx = fixture().await?;
    let (provider, _server) = super::agentreads::automatic_provider(0).await?;
    let (router, _) = super::agentreads::controller_router(&fx.url, provider);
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
