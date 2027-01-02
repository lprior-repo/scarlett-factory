use super::*;

#[tokio::test]
async fn mcp_event_discovery_and_missing_servers_return_typed_errors() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;
    let server_error = json!({"error": "MCP server with ID 'no-such-server' not found"});

    let (status, events) =
        send(&router, Method::GET, "/api/mcp/no-such-server/events", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(events, server_error);

    let cases = [
        (
            Method::POST,
            "/api/mcp/no-such-server/events/ticket.created/poll",
            json!({"arguments": {"project": "web"}, "cursor": "c0", "maxEvents": 5}),
        ),
        (
            Method::POST,
            "/api/mcp/no-such-server/events/ticket.created/stream",
            json!({"arguments": {"project": "web"}, "cursor": null}),
        ),
        (
            Method::POST,
            "/api/mcp/no-such-server/events/ticket.created/emit",
            json!({"data": {"id": "ticket-9"}}),
        ),
        (
            Method::POST,
            "/api/mcp/no-such-server/tasks/task-key/cancel",
            json!({"ignored":"body schema is not configured"}),
        ),
        (
            Method::POST,
            "/api/mcp/no-such-server/tasks/task-key/input",
            json!({"inputResponses": {"approval":{"action":"accept"}}}),
        ),
    ];
    for (method, path, body) in cases {
        let (status, response) = send(&router, method, path, Some(body)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        if path.ends_with("/emit") {
            assert_eq!(response, json!({"error":"Not Found"}));
        } else {
            assert_eq!(response, server_error, "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn mcp_event_and_message_payloads_validate_before_server_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;
    let cases = [
        (
            "/api/mcp/no-such-server/events/ticket.created/poll",
            json!({"maxEvents": "5"}),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "maxEvents",
                    "message": "Invalid input: expected number, received string"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/poll",
            json!({"maxEvents": 0}),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "maxEvents",
                    "message": "Too small: expected number to be >=1"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/poll",
            json!({"maxEvents": 1001}),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "maxEvents",
                    "message": "Too big: expected number to be <=1000"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/poll",
            json!({"maxEvents": 1.5}),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "maxEvents",
                    "message": "Invalid input: expected int, received float"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/poll",
            json!({"arguments": [], "cursor": 4}),
            json!({
                "error": "Invalid request body",
                "issues": [
                    {"field":"arguments","message":"Invalid input: expected record, received array"},
                    {"field":"cursor","message":"Invalid input: expected string, received number"}
                ]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/stream",
            json!({"arguments": "bad", "cursor": false}),
            json!({
                "error": "Invalid request body",
                "issues": [
                    {"field":"arguments","message":"Invalid input: expected record, received string"},
                    {"field":"cursor","message":"Invalid input: expected string, received boolean"}
                ]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/stream",
            json!([]),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "root",
                    "message": "Invalid input: expected object, received array"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/emit",
            json!({"data": "not-an-object"}),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "data",
                    "message": "Invalid input: expected record, received string"
                }]
            }),
        ),
        (
            "/api/mcp/no-such-server/events/ticket.created/emit",
            json!({}),
            json!({
                "error": "Invalid request body",
                "issues": [{
                    "field": "data",
                    "message": "Invalid input: expected record, received undefined"
                }]
            }),
        ),
    ];

    for (path, body, expected) in cases {
        let (status, response) = send(&router, Method::POST, path, Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(response, expected, "{path}");
    }

    let missing_server = json!({"error": "MCP server 'no-such-server' not found"});
    for body in [
        json!({"jsonrpc": "2.0", "method": "ping", "id": 1}),
        json!("payload"),
    ] {
        let (status, response) = send(
            &router,
            Method::POST,
            "/api/mcp/no-such-server/messages",
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(response, missing_server);
    }

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/mcp/no-such-server/messages")
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("not json"))?;
    let response = tower::ServiceExt::oneshot(router.clone(), request).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let malformed: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(malformed["error"], "Invalid request body");
    assert_eq!(malformed["issues"][0]["field"], "body");

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/mcp/no-such-server/messages")
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("null"))?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let missing: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(missing, missing_server);
    Ok(())
}
