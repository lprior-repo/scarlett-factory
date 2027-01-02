use super::*;

#[tokio::test]
async fn mounted_mcp_task_list_validates_filters_before_missing_server_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/mcp/no-such-server/tasks?limit=20&cursor=page-2&status=working&surface=slow_report&client=client-a&key=task-a",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"MCP server with ID 'no-such-server' not found"})
    );

    let cases = [
        ("limit=0", "limit", "Too small: expected number to be >=1"),
        ("limit=201", "limit", "Too big: expected number to be <=200"),
        (
            "limit=1.5",
            "limit",
            "Invalid input: expected int, received float",
        ),
        (
            "cursor=",
            "cursor",
            "Too small: expected string to have >=1 characters",
        ),
        (
            "surface=",
            "surface",
            "Too small: expected string to have >=1 characters",
        ),
        (
            "client=",
            "client",
            "Too small: expected string to have >=1 characters",
        ),
        (
            "key=",
            "key",
            "Too small: expected string to have >=1 characters",
        ),
    ];
    for (query, field, message) in cases {
        let (status, body) = send(
            &router,
            Method::GET,
            &format!("/api/mcp/no-such-server/tasks?{query}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["error"], "Invalid query parameters", "{query}");
        assert_eq!(body["issues"][0]["field"], field, "{query}");
        assert_eq!(body["issues"][0]["message"], message, "{query}");
    }

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/mcp/no-such-server/tasks?status=running",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid query parameters");
    assert_eq!(body["issues"][0]["field"], "status");
    assert_eq!(
        body["issues"][0]["message"],
        r#"Invalid option: expected one of "working"|"input_required"|"completed"|"failed"|"cancelled""#
    );

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/mcp/no-such-server/tasks?status=input_required",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["error"],
        "MCP server with ID 'no-such-server' not found"
    );

    for query in ["status=working&status=completed", "limit=10&limit=20"] {
        let (status, body) = send(
            &router,
            Method::GET,
            &format!("/api/mcp/no-such-server/tasks?{query}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(body["error"], "Invalid query parameters", "{query}");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_mcp_task_find_input_and_cancel_validate_before_missing_server_lookup() -> TestResult
{
    let fx = fixture().await?;
    let router = mcp_authenticated(&fx, router_for(&fx).await?, MCP_TEST_PROJECT).await?;
    let find_path = "/api/mcp/no-such-server/tasks/find";
    let input_path = "/api/mcp/no-such-server/tasks/task-key/input";
    let cancel_path = "/api/mcp/no-such-server/tasks/task-key/cancel";

    for (body, field, message) in [
        (
            json!({}),
            "taskId",
            "Invalid input: expected string, received undefined".to_owned(),
        ),
        (
            json!({"taskId":""}),
            "taskId",
            "Too small: expected string to have >=1 characters".to_owned(),
        ),
        (
            json!({"taskId":"x".repeat(513)}),
            "taskId",
            "Too big: expected string to have <=512 characters".to_owned(),
        ),
    ] {
        let (status, response) = send(&router, Method::POST, find_path, Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(response["error"], "Invalid request body");
        assert_eq!(response["issues"][0]["field"], field);
        assert_eq!(response["issues"][0]["message"], message);
    }

    let (status, body) = send(
        &router,
        Method::POST,
        find_path,
        Some(json!({"taskId":"client-visible-task-id"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"MCP server with ID 'no-such-server' not found"})
    );

    let (status, body) = send(&router, Method::POST, input_path, Some(json!({}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["field"], "inputResponses");
    assert_eq!(
        body["issues"][0]["message"],
        "Invalid input: expected record, received undefined"
    );

    let (status, body) = send(
        &router,
        Method::POST,
        input_path,
        Some(json!({"inputResponses":{"approve":"accept"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], "inputResponses.approve");
    assert_eq!(
        body["issues"][0]["message"],
        "Invalid input: expected record, received string"
    );

    let (status, body) = send(
        &router,
        Method::POST,
        input_path,
        Some(json!({"inputResponses":{"approve":{"action":"accept"}}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"MCP server with ID 'no-such-server' not found"})
    );

    let (status, body) = send(&router, Method::POST, cancel_path, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"MCP server with ID 'no-such-server' not found"})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        cancel_path,
        Some(json!({"ignored":"body is not part of this route's schema"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"MCP server with ID 'no-such-server' not found"})
    );
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(cancel_path)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("not json"))?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["field"], "body");
    Ok(())
}
