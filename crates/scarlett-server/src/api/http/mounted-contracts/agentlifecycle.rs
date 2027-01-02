use super::*;

async fn raw_bytes(router: &Router, path: &str, body: Vec<u8>) -> TestResult<(StatusCode, Bytes)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", V1_PROJECT)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))?;
    let response = timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024).await?;
    Ok((status, bytes))
}

#[tokio::test]
async fn mounted_agent_writes_enforce_the_upstream_body_limit() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for path in [
        "/api/agents/code-agent/generate",
        "/api/agents/code-agent/stream",
        "/api/agents/code-agent/observe",
        "/api/agents/code-agent/recover",
        "/api/agents/code-agent/approve-tool-call",
        "/api/agents/code-agent/decline-tool-call",
        "/api/agents/code-agent/approve-tool-call-generate",
        "/api/agents/code-agent/decline-tool-call-generate",
        "/api/agents/code-agent/network",
    ] {
        let (status, body) = raw_bytes(&router, path, vec![b' '; 4_718_592]).await?;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{path}: {}",
            String::from_utf8_lossy(&body)
        );
        let (status, body) = raw_bytes(&router, path, vec![b' '; 4_718_593]).await?;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({"error":"Request body too large"}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn observe_rejects_unknown_agent_and_unknown_run() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/no-such-agent/observe",
        Some(json!({"runId":"missing"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Agent with id no-such-agent not found");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/observe",
        Some(json!({"runId":"missing"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Run not found");
    Ok(())
}

#[tokio::test]
async fn observe_rejects_non_numeric_offsets_before_run_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/observe",
        Some(json!({"runId":"replay","offset":"0.25"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["issues"][0]["field"], "offset", "{body}");
    Ok(())
}

#[tokio::test]
async fn lifecycle_endpoints_validate_required_run_fields_before_run_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for path in [
        "/api/agents/code-agent/observe",
        "/api/agents/code-agent/recover",
    ] {
        let (status, body) = send(&router, Method::POST, path, Some(json!({}))).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(body["issues"][0]["field"], "runId", "{path}: {body}");
    }
    Ok(())
}

async fn assert_recovery_unavailable(router: &Router) -> TestResult {
    let (status, body) = send(
        router,
        Method::POST,
        "/api/agents/workflow-builder/recover",
        Some(json!({"runId":"replay"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "No suspended run");
    Ok(())
}

fn events(bytes: &[u8]) -> TestResult<Vec<Value>> {
    Ok(std::str::from_utf8(bytes)?
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?)
}

#[tokio::test]
async fn disconnected_generation_can_be_observed_live_and_replayed_by_offset() -> TestResult {
    use crate::units::agent_generate::ProviderEndpointOverride;
    use futures_util::{StreamExt, stream};
    use std::sync::Arc;
    let fx = fixture().await?;
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let app=Router::new().route("/v1/responses",axum::routing::post(move || {
        let gate=gate.clone();
        async move {
            let first="data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"prefix\"}\n\n";
            let chunks=stream::iter([Ok::<_,std::io::Error>(first)]).chain(stream::once(async move {
                gate.notified().await;
                Ok(concat!("data: {\"type\":\"response.output_text.delta\",\"item_id\":\"msg\",\"delta\":\"suffix\"}\n\n",
                    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp\",\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"id\":\"msg\",\"content\":[{\"type\":\"output_text\",\"text\":\"prefixsuffix\"}]}]}}\n\n"))
            }));
            ([(header::CONTENT_TYPE,"text/event-stream")],Body::from_stream(chunks))
        }
    }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(ProviderEndpointOverride {
            base,
            key: "local-test-key".to_owned(),
        }));
    let observe = "/api/agents/workflow-builder/observe";
    let post = |path: &str, input: Value| {
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header("x-scarlett-project", V1_PROJECT)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(input.to_string()))
    };
    let request = post(
        "/api/agents/workflow-builder/stream",
        json!({"model":"openai/gpt-4o-mini","runId":"replay","activeTools":[],"messages":"Test observer"}),
    )?;
    let response = timeout(Duration::from_secs(5), router.clone().oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::OK);
    let mut live = response.into_body().into_data_stream();
    let prefix = events(&live.next().await.ok_or("No stream prefix")??)?;
    assert_eq!(
        prefix.last().ok_or("No delta")?["payload"]["text"],
        "prefix"
    );
    for (i, event) in prefix.iter().enumerate() {
        assert_eq!(event["index"], i);
    }
    drop(live);
    let fresh = router_for(&fx).await?;
    let (status, _) = send(
        &fresh,
        Method::POST,
        "/api/agents/code-agent/observe",
        Some(json!({"runId":"replay"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let response = fresh
        .clone()
        .oneshot(post(observe, json!({"runId":"replay"}))?)
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let mut follow = response.into_body().into_data_stream();
    let observed = timeout(Duration::from_secs(2), follow.next())
        .await?
        .ok_or("No replay before EOF")??;
    assert_eq!(events(&observed)?, prefix);
    assert!(
        prefix.len() > 1,
        "expected committed events after the cursor"
    );
    let mut resumed_request = post(observe, json!({"runId":"replay"}))?;
    resumed_request
        .headers_mut()
        .insert("last-event-id", axum::http::HeaderValue::from_static("0"));
    let resumed_response = fresh.clone().oneshot(resumed_request).await?;
    assert_eq!(resumed_response.status(), StatusCode::OK);
    let mut resumed = resumed_response.into_body().into_data_stream();
    let replayed = timeout(Duration::from_secs(2), resumed.next())
        .await?
        .ok_or("No resumed replay before EOF")??;
    assert_eq!(events(&replayed)?, prefix[1..]);
    assert_recovery_unavailable(&fresh).await?;
    release.notify_one();
    let tail = timeout(Duration::from_secs(5), async {
        let mut values = Vec::new();
        while let Some(chunk) = follow.next().await {
            values.extend(events(&chunk?)?);
        }
        Ok::<_, Box<dyn std::error::Error>>(values)
    })
    .await??;
    let resumed_tail = timeout(Duration::from_secs(5), async {
        let mut values = Vec::new();
        while let Some(chunk) = resumed.next().await {
            values.extend(events(&chunk?)?);
        }
        Ok::<_, Box<dyn std::error::Error>>(values)
    })
    .await??;
    server.abort();
    assert_eq!(resumed_tail, tail);
    assert_eq!(tail[0]["payload"]["text"], "suffix");
    assert_eq!(tail.last().ok_or("No terminal frame")?["type"], "finish");
    let (status, _, bytes) = raw(
        &fresh,
        Method::POST,
        observe,
        Some(json!({"runId":"replay","offset":prefix.len()})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(events(&bytes)?, tail);
    let (_, _, full_bytes) = raw(
        &fresh,
        Method::POST,
        observe,
        Some(json!({"runId":"replay"})),
    )
    .await?;
    let full = events(&full_bytes)?;
    for (offset, index) in [(json!(-1), 0), (json!(0.25), 1)] {
        let (status, _, bytes) = raw(
            &fresh,
            Method::POST,
            observe,
            Some(json!({"runId":"replay","offset":offset})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let replayed = events(&bytes)?;
        assert_eq!(
            replayed.first().ok_or("Missing numeric replay")?["index"],
            index
        );
    }
    let (_, _, bytes) = raw(
        &fresh,
        Method::POST,
        observe,
        Some(json!({"runId":"replay","offset":1.5})),
    )
    .await?;
    assert_eq!(
        events(&bytes)?,
        full[2..],
        "fractional offset resumes after the lower numbered index"
    );
    let (_, _, bytes) = raw(
        &fresh,
        Method::POST,
        observe,
        Some(json!({"runId":"replay","offset":prefix.len()+tail.len()})),
    )
    .await?;
    assert!(bytes.is_empty());
    assert_recovery_unavailable(&fresh).await?;
    Ok(())
}
