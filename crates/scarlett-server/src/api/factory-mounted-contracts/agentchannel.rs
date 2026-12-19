use super::*;
use futures_util::StreamExt;

#[path = "threadapproval.rs"]
mod threadapproval;

#[tokio::test]
async fn mounted_subscribe_returns_the_requested_owned_thread_history() -> TestResult {
    let fx = fixture().await?;
    sqlx::raw_sql(include_str!(
        "../../../../../rust/parity/sql/factory-mastra-api-memory-seed.sql"
    ))
    .execute(&fx.pool)
    .await?;
    let router = router_for(&fx).await?;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/agents/code-agent/threads/subscribe")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "threadId":"memory-thread-a",
                "resourceId":"local",
                "withInitialHistory":{"perPage":1}
            })
            .to_string(),
        ))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let frame = timeout(
        Duration::from_secs(2),
        response.into_body().into_data_stream().next(),
    )
    .await?
    .ok_or("subscribe ended before its initial history frame")??;
    let payload = std::str::from_utf8(&frame)?
        .strip_prefix("data: ")
        .ok_or("initial history frame was not an SSE data event")?;
    let event: Value = serde_json::from_str(payload.trim())?;
    assert_eq!(event["type"], "thread-history");
    assert_eq!(event["payload"]["hasMore"], true);
    let messages = event["payload"]["messages"]
        .as_array()
        .ok_or("initial history event omitted messages")?;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["id"], "memory-message-a2");
    assert_eq!(messages[0]["role"], "assistant");
    Ok(())
}

#[tokio::test]
async fn mounted_send_tool_approval_validates_fields_and_reports_missing_pending_call() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let path = "/api/agents/workflow-builder/send-tool-approval";

    let (status, invalid) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"resourceId":"local","threadId":"approval-thread","toolCallId":"call-1","approved":"yes"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["error"], "Invalid request body");
    assert!(invalid["issues"].as_array().is_some_and(|issues| {
        issues.iter().any(|issue| {
            issue["field"] == "approved"
                && issue["message"] == "Invalid input: expected boolean, received string"
        })
    }));

    let (status, missing) = send(
        &router,
        Method::POST,
        path,
        Some(json!({
            "resourceId":"local",
            "threadId":"approval-thread",
            "toolCallId":"call-1",
            "approved":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{missing}");
    let error = missing["error"]
        .as_str()
        .ok_or("missing-pending-call response omitted its error")?;
    assert!(error.contains("sendToolApproval()"), "{error}");
    assert!(error.contains("approval-thread"), "{error}");
    Ok(())
}
