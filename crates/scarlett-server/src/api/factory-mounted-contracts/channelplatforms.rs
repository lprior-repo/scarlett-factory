use super::*;

#[tokio::test]
async fn channel_platform_listing_and_installations_are_empty_without_adapters() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, platforms) = send(&router, Method::GET, "/api/channels/platforms", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(platforms, json!([]));

    let (status, installations) = send(
        &router,
        Method::GET,
        "/api/channels/slack/installations",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        installations,
        json!({"error": "Channel \"slack\" is not registered. Available: none"})
    );
    Ok(())
}

#[tokio::test]
async fn channel_mutations_validate_connect_and_reject_unknown_platforms() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, invalid_connect) = send(
        &router,
        Method::POST,
        "/api/channels/slack/connect",
        Some(json!({"agentId": 7})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_connect,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": "agentId",
                "message": "Invalid input: expected string, received number"
            }]
        })
    );

    let (status, connect) = send(
        &router,
        Method::POST,
        "/api/channels/slack/connect",
        Some(json!({"agentId": "agent-1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        connect,
        json!({"error": "Channel \"slack\" is not registered. Available: none"})
    );

    for path in [
        "/api/channels/nope/agent-1/reconcile",
        "/api/channels/slack/agent-1/disconnect",
    ] {
        let (status, response) = send(&router, Method::POST, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        let platform = path.split('/').nth(3).ok_or("missing channel platform")?;
        assert_eq!(
            response,
            json!({"error": format!("Channel \"{platform}\" is not registered. Available: none")}),
            "{path}"
        );
    }

    Ok(())
}
