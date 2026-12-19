use super::*;

#[tokio::test]
async fn tool_provider_write_routes_validate_consumer_payloads_before_runtime_dispatch()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, authorize) = send(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/authorize",
        Some(json!({ "toolkit": 7 })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{authorize}");
    assert_eq!(
        authorize,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": "toolkit",
                "message": "Invalid input: expected string, received number"
            }]
        })
    );

    let (status, connection_status) = send(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        Some(json!({
            "items": [{ "connectionId": 7, "toolkit": "sample" }]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{connection_status}");
    assert_eq!(
        connection_status,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": "items.0.connectionId",
                "message": "Invalid input: expected string, received number"
            }]
        })
    );

    let (status, update) = send(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/connection-1",
        Some(json!({ "label": 7 })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{update}");
    assert_eq!(
        update,
        json!({
            "error": "Invalid request body",
            "issues": [{ "field": "label", "message": "Invalid input" }]
        })
    );
    Ok(())
}

#[tokio::test]
async fn valid_tool_provider_write_inputs_reach_the_unconfigured_runtime_boundary() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for (method, path, body) in [
        (
            Method::POST,
            "/api/tool-providers/sample-tools/authorize",
            json!({ "toolkit": "sample" }),
        ),
        (
            Method::POST,
            "/api/tool-providers/sample-tools/connection-status",
            json!({
                "items": [{ "connectionId": "connection-1", "toolkit": "sample" }]
            }),
        ),
        (
            Method::PATCH,
            "/api/tool-providers/sample-tools/connections/connection-1",
            json!({ "label": "Renamed" }),
        ),
        (
            Method::PATCH,
            "/api/tool-providers/sample-tools/connections/connection-1",
            json!({ "label": null }),
        ),
        (
            Method::PATCH,
            "/api/tool-providers/sample-tools/connections/connection-1",
            json!({ "label": "" }),
        ),
    ] {
        let (status, response) = send(&router, method, path, Some(body)).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {response}"
        );
        assert_eq!(
            response,
            json!({"error":"Editor is not configured"}),
            "{path}"
        );
    }
    Ok(())
}
