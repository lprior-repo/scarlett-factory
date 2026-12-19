use super::*;

#[tokio::test]
async fn run_abort_rejects_unknown_agents_and_unknown_runs() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/no-such-agent/runs/run-1/abort",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Agent with id no-such-agent not found");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/runs/no-active-run/abort",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Run not found");
    Ok(())
}

#[tokio::test]
async fn thread_abort_validates_target_and_unknown_agents() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/no-such-agent/threads/abort",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Agent with id no-such-agent not found");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/threads/abort",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["path"], json!(["threadId"]));
    Ok(())
}

#[tokio::test]
async fn abort_ends_a_stream_while_the_next_provider_frame_is_pending() -> TestResult {
    use crate::units::factory_mastra_api_agent_generate::ProviderEndpointOverride;
    use futures_util::{StreamExt, stream};
    let fx = fixture().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider=Router::new().route("/v1/responses",axum::routing::post(||async {
        let first="data: {\"type\":\"response.output_text.delta\",\"item_id\":\"message-1\",\"delta\":\"before abort\"}\n\n";
        let chunks=stream::iter([Ok::<_,std::io::Error>(first)]).chain(stream::pending());
        ([(header::CONTENT_TYPE,"text/event-stream")],Body::from_stream(chunks))
    }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(ProviderEndpointOverride {
            base,
            key: "local-test-key".to_owned(),
        }));
    let request=Request::builder().method(Method::POST).uri("/api/agents/workflow-builder/stream").header(header::HOST,"localhost").header(header::CONTENT_TYPE,"application/json")
        .body(Body::from(json!({"messages":[{"role":"user","content":"stream until interrupted"}],"model":"openai/gpt-4o-mini","runId":"live","activeTools":[]}).to_string()))?;
    let response = timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::OK);
    let mut chunks = response.into_body().into_data_stream();
    let first = timeout(Duration::from_secs(5), chunks.next())
        .await?
        .ok_or("expected initial frame")??;
    assert!(std::str::from_utf8(&first)?.contains("before abort"));
    let (abort, tail) = tokio::join!(
        send(
            &router,
            Method::POST,
            "/api/agents/workflow-builder/runs/live/abort",
            None
        ),
        timeout(Duration::from_secs(6), chunks.next())
    );
    server.abort();
    assert_eq!(abort?, (StatusCode::OK, json!({"aborted":true})));
    let tail = tail?.ok_or("missing abort frame")??;
    let text = std::str::from_utf8(&tail)?;
    assert!(text.contains("\"type\":\"abort\""), "{text}");
    assert!(text.ends_with("data: [DONE]\n\n"));
    let (status, _, replayed) = raw(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/observe",
        Some(json!({"runId":"live"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let replayed = std::str::from_utf8(&replayed)?;
    assert!(replayed.contains("before abort"), "{replayed}");
    assert!(replayed.contains("\"type\":\"abort\""), "{replayed}");
    let (status, again) = send(
        &router,
        Method::POST,
        "/api/agents/workflow-builder/runs/live/abort",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again, json!({"aborted":false}));
    assert!(
        timeout(Duration::from_secs(1), chunks.next())
            .await?
            .is_none()
    );
    Ok(())
}
