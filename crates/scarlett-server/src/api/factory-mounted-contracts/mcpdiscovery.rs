use super::*;

#[tokio::test]
async fn mounted_mcp_builtin_and_server_registry_discovery() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;

    let (status, builtin) = send(&router, Method::GET, "/api/mcp/builtin", None).await?;
    assert_eq!(status, StatusCode::OK, "{builtin}");
    assert_eq!(
        builtin,
        json!({"enabled":false,"disabledReason":"production-without-auth"})
    );

    for path in [
        "/api/mcp/v0/servers",
        "/api/mcp/v0/servers?limit=1&offset=0",
    ] {
        let (status, listing) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {listing}");
        assert_eq!(
            listing,
            json!({"servers":[],"total_count":0,"next":null}),
            "{path}"
        );
    }

    let (status, invalid_query) = send(
        &router,
        Method::GET,
        "/api/mcp/v0/servers?page=not-a-number",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_query,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"page","message":"Invalid input: expected number, received NaN"}]
        })
    );

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/mcp/v0/servers/no-such-server?version=1.0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        detail,
        json!({"error":"MCP server with ID 'no-such-server' not found"})
    );

    let (status, invalid_version) = send(
        &router,
        Method::GET,
        "/api/mcp/v0/servers/no-such-server?version=1.0&version=2.0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid_version["error"], "Invalid query parameters");
    assert_eq!(invalid_version["issues"][0]["field"], "version");
    Ok(())
}

#[tokio::test]
async fn mounted_mcp_transports_fail_promptly_when_unavailable() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;

    for method in [Method::GET, Method::POST] {
        let (status, body) = send(&router, method, "/api/mcp", None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body, json!({"error":"Not Found"}));
    }

    let expected_server = json!({"error":"MCP server with ID 'no-such-server' not found"});
    for path in [
        "/api/mcp/no-such-server/tools",
        "/api/mcp/no-such-server/tools/t1",
        "/api/mcp/no-such-server/resources",
        "/api/mcp/no-such-server/events",
        "/api/mcp/no-such-server/tasks",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body, expected_server, "{path}");
    }
    for (path, body) in [
        ("/api/mcp/no-such-server/events/evt/poll", json!({})),
        ("/api/mcp/no-such-server/events/evt/stream", json!({})),
        (
            "/api/mcp/no-such-server/events/evt/emit",
            json!({"data":{}}),
        ),
        (
            "/api/mcp/no-such-server/tasks/find",
            json!({"taskId":"opaque-task-id"}),
        ),
        ("/api/mcp/no-such-server/tasks/key/cancel", json!({})),
        (
            "/api/mcp/no-such-server/tasks/key/input",
            json!({"inputResponses":{}}),
        ),
    ] {
        let (status, response) = send(&router, Method::POST, path, Some(body)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        if path.ends_with("/emit") {
            assert_eq!(response, json!({"error":"Not Found"}));
        } else {
            assert_eq!(response, expected_server, "{path}");
        }
    }

    let cases = [
        (
            Method::POST,
            json!({"jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{}},"id":1}),
        ),
        (Method::POST, json!({"method":"initialize","id":1})),
        (Method::POST, json!({"jsonrpc":"2.0","id":1})),
        (Method::POST, json!({"jsonrpc":"2.0","method":"ping"})),
        (
            Method::POST,
            json!({"jsonrpc":"1.0","method":"ping","id":1}),
        ),
        (
            Method::POST,
            json!({"jsonrpc":"2.0","method":"methods/list","id":1}),
        ),
        (
            Method::POST,
            json!([{"jsonrpc":"2.0","method":"ping","id":1}]),
        ),
        (Method::POST, json!("not a JSON-RPC request")),
        (Method::PUT, json!({"jsonrpc":"2.0","method":"ping","id":1})),
        (
            Method::DELETE,
            json!({"jsonrpc":"2.0","method":"ping","id":1}),
        ),
    ];
    let expected_mcp = json!({"error":"MCP server 'no-such-server' not found"});
    for path in ["/api/mcp/no-such-server/mcp", "/api/mcp/no-such-server/sse"] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(body, expected_mcp, "{path}");
    }
    for (method, request) in cases {
        let (status, body) = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            send(
                &router,
                method.clone(),
                "/api/mcp/no-such-server/mcp",
                Some(request),
            ),
        )
        .await??;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method}: {body}");
        assert_eq!(body, expected_mcp, "{method}");
    }

    let (status, _headers, bytes) = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        raw(&router, Method::GET, "/api/mcp/no-such-server/sse", None),
    )
    .await??;
    let sse_error: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        sse_error,
        json!({"error":"MCP server 'no-such-server' not found"})
    );
    Ok(())
}
