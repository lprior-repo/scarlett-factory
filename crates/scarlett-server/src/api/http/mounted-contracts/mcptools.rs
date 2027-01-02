use super::*;

#[tokio::test]
async fn mcp_tool_and_resource_requests_validate_payloads() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;
    let cases = [
        (
            "/api/mcp/no-such-server/tools/t1/execute",
            json!("bad"),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "root",
                    "message": "Invalid input: expected object, received string"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/resources/read",
            json!(1),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "root",
                    "message": "Invalid input: expected object, received number"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/resources/read",
            json!({ "uri": 7 }),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "uri",
                    "message": "Invalid input: expected string, received number"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/tools/t1/execute",
            json!([]),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "root",
                    "message": "Invalid input: expected object, received array"
                }]
            }),
        ),
    ];

    for (path, body, expected) in cases {
        let (status, response) = send(&router, Method::POST, path, Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(response, expected, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn mcp_tool_and_resource_routes_return_typed_missing_server_errors() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;
    let cases = [
        (Method::GET, "/api/mcp/no-such-server/tools", None),
        (Method::GET, "/api/mcp/no-such-server/tools/t1", None),
        (
            Method::POST,
            "/api/mcp/no-such-server/tools/t1/execute",
            Some(json!({ "data": {} })),
        ),
        (Method::GET, "/api/mcp/no-such-server/resources", None),
        (
            Method::POST,
            "/api/mcp/no-such-server/resources/read",
            Some(json!({ "uri": "ui://example/app" })),
        ),
    ];
    let expected = json!({ "error": "MCP server with ID 'no-such-server' not found" });

    for (method, path, body) in cases {
        let (status, response) = send(&router, method, path, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response, expected, "{path}");
    }

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/mcp/no-such-server/resources/read")
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["field"], "uri");
    Ok(())
}
