use super::*;
use futures_util::StreamExt as _;

const STREAM: &str = "/api/mcp/scarlett/sse";

async fn connect(router: &Router, path: &str) -> TestResult<(String, axum::body::BodyDataStream)> {
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::GET)
                .uri(path)
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header(header::ACCEPT, "text/event-stream")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "text/event-stream");
    let mut stream = response.into_body().into_data_stream();
    let endpoint = frame(&mut stream, "endpoint").await?;
    assert!(endpoint.starts_with("/api/mcp/scarlett/messages?sessionId="));
    Ok((endpoint, stream))
}

async fn frame(stream: &mut axum::body::BodyDataStream, event: &str) -> TestResult<String> {
    let bytes = timeout(Duration::from_secs(3), stream.next())
        .await?
        .ok_or("missing stream frame")??;
    let frame = std::str::from_utf8(&bytes)?;
    assert!(frame.lines().any(|line| line == format!("event: {event}")));
    Ok(frame.lines().find_map(|line| line.strip_prefix("data: "))
        .ok_or("missing frame data")?.to_owned())
}

async fn message(router: &Router, endpoint: &str, stream: &mut axum::body::BodyDataStream, body: Value) -> TestResult<Value> {
    let (status, _, response) = raw(router, Method::POST, endpoint, Some(body)).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(response.is_empty());
    Ok(serde_json::from_str(&frame(stream, "message").await?)?)
}

#[tokio::test]
async fn legacy_session_routes_deliver_rpc_results_only_to_their_opening_client() -> TestResult {
    let fx = fixture().await?;
    let mounted = mount(router_for(&fx).await?, Settings::new(None, ORIGIN, None, false, false));
    let owner = in_project(&fx, mounted.clone(), PROJECT).await?;
    let foreign = in_project(&fx, mounted.clone(), OTHER_PROJECT).await?;
    let stranger = in_project_as(&fx, mounted, "a7100000-0000-4000-8000-000000000003", PROJECT).await?;
    let (endpoint, mut stream) = connect(&owner, &format!("{STREAM}?readonly=true&toolsets=agents")).await?;
    let (other_endpoint, mut other_stream) = connect(&owner, STREAM).await?;
    assert_ne!(endpoint, other_endpoint);
    let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"1"}}});
    let response = message(&owner, &endpoint, &mut stream, initialize).await?;
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(response["result"]["serverInfo"]["name"], "Scarlett");
    let (status, _, bytes) = raw(&owner, Method::POST, &endpoint, Some(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert!(bytes.is_empty());
    let list = json!({"jsonrpc":"2.0","id":2,"method":"tools/list"});
    for router in [&foreign, &stranger] {
        assert_eq!(send(router, Method::POST, &endpoint, Some(list.clone())).await?.0, StatusCode::NOT_FOUND);
    }
    let response = message(&owner, &endpoint, &mut stream, list.clone()).await?;
    assert_eq!(response["id"], 2);
    let tools = response["result"]["tools"].as_array().ok_or("missing tools")?;
    assert!(tools.iter().any(|tool| tool["name"] == "get_agent"));
    assert!(!tools.iter().any(|tool| tool["name"] == "call_agent" || tool["name"] == "start_workflow"));
    let response = message(&owner, &endpoint, &mut stream, tool("get_agent", json!({"agentId":"code-agent"}))).await?;
    assert_eq!(response["id"], 9);
    assert_eq!(response["result"]["structuredContent"]["name"], "Code Agent");
    let response = message(&owner, &other_endpoint, &mut other_stream, json!({"jsonrpc":"2.0","id":4,"method":"ping"})).await?;
    assert_eq!(response, json!({"jsonrpc":"2.0","id":4,"result":{}}));
    drop(stream);
    assert_eq!(send(&owner, Method::POST, &endpoint, Some(list)).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn legacy_session_rejects_changed_principal_for_same_credential() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(&fx, mount(router_for(&fx).await?, Settings::new(None, ORIGIN, None, false, false)), PROJECT).await?;
    let (endpoint, mut stream) = connect(&router, STREAM).await?;
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    assert_eq!(message(&router, &endpoint, &mut stream, ping.clone()).await?["id"], 1);
    sqlx::query("UPDATE scarlett_api_credentials SET user_id = $1 WHERE id = $2 AND org_id = $3")
        .bind("changed-user")
        .bind(mcp_credential_id(PROJECT)?)
        .bind("local")
        .execute(&fx.pool)
        .await?;
    assert_eq!(send(&router, Method::POST, &endpoint, Some(ping)).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn expired_unpolled_session_rejects_messages() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(&fx, mount(router_for(&fx).await?, Settings::new(None, ORIGIN, None, false, false)), PROJECT).await?;
    let (endpoint, _stream) = connect(&router, STREAM).await?;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(901)).await;
    tokio::time::resume();
    let ping = json!({"jsonrpc":"2.0","id":1,"method":"ping"});
    assert_eq!(send(&router, Method::POST, &endpoint, Some(ping)).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn slow_submission_bodies_do_not_reserve_reply_capacity() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(&fx, mount(router_for(&fx).await?, Settings::new(None, ORIGIN, None, false, false)), PROJECT).await?;
    let (endpoint, mut stream) = connect(&router, STREAM).await?;
    let mut pending = Vec::new();
    for _ in 0..2 {
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let body = Body::from_stream(futures_util::stream::once(async move {
            let _ = started.send(());
            let _ = wait.await;
            Ok::<_, std::io::Error>(Bytes::from_static(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#))
        }));
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(&endpoint)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)?;
        let task = tokio::spawn(router.clone().oneshot(request));
        timeout(Duration::from_secs(3), ready).await??;
        pending.push((release, task));
    }
    let reply = message(&router, &endpoint, &mut stream, json!({"jsonrpc":"2.0","id":1,"method":"ping"})).await?;
    assert_eq!(reply, json!({"jsonrpc":"2.0","id":1,"result":{}}));
    for (release, task) in pending {
        let _ = release.send(());
        assert_eq!(timeout(Duration::from_secs(3), task).await???.status(), StatusCode::ACCEPTED);
    }
    Ok(())
}

#[tokio::test]
async fn legacy_session_rejects_invalid_submissions_and_bounds_pending_replies() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(&fx, mount(router_for(&fx).await?, Settings::new(None, ORIGIN, None, false, false)), PROJECT).await?;
    let (endpoint, mut stream) = connect(&router, STREAM).await?;
    let ping = |id| json!({"jsonrpc":"2.0","id":id,"method":"ping"});
    let path = format!("{endpoint}&sessionId={}", uuid::Uuid::new_v4());
    assert_eq!(send(&router, Method::POST, &path, Some(ping(0))).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(raw(&router, Method::POST, STREAM, None).await?.0, StatusCode::METHOD_NOT_ALLOWED);
    for id in [1, 2] {
        assert_eq!(raw(&router, Method::POST, &endpoint, Some(ping(id))).await?.0, StatusCode::ACCEPTED);
    }
    let third = {
        let router = router.clone();
        let endpoint = endpoint.clone();
        tokio::spawn(async move {
            raw(&router, Method::POST, &endpoint, Some(ping(3)))
                .await
                .map_err(|error| std::io::Error::other(error.to_string()))
        })
    };
    assert_eq!(raw(&router, Method::POST, &endpoint, Some(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))).await?.0, StatusCode::ACCEPTED);
    for id in [1, 2] {
        let response: Value = serde_json::from_str(&frame(&mut stream, "message").await?)?;
        assert_eq!(response, json!({"jsonrpc":"2.0","id":id,"result":{}}));
    }
    assert_eq!(timeout(Duration::from_secs(3), third).await???.0, StatusCode::ACCEPTED);
    assert_eq!(serde_json::from_str::<Value>(&frame(&mut stream, "message").await?)?, json!({"jsonrpc":"2.0","id":3,"result":{}}));
    Ok(())
}
