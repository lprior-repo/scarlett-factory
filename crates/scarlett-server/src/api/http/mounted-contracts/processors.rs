use super::*;

#[tokio::test]
async fn mounted_processor_catalog_details_and_provider_routes_match_consumer_contract()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, catalog) = send(&router, Method::GET, "/api/processors", None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    assert_eq!(catalog["personal-data-filter"]["id"], "personal-data-filter");
    assert!(catalog.get("plan-rejection-abort").is_none());

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/processors/personal-data-filter",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], "personal-data-filter");
    assert_eq!(detail["phases"], json!(["input", "inputStep"]));

    let (status, missing) =
        send(&router, Method::GET, "/api/processors/does-not-exist", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing, json!({"error":"Processor not found"}));

    for path in [
        "/api/processor-providers",
        "/api/processor-providers/sample-processor",
        "/api/processor-providers/not-registered",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}: {body}");
        assert_eq!(body, json!({"error":"Editor is not configured"}), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn mounted_processor_execute_handles_messages_phases_and_missing_processors() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let messages = json!([
        {"role":"system","content":"Use the user request as the task."},
        {"role":"user","content":{"parts":[{"type":"text","text":"Review this patch."}]}}
    ]);

    let (status, unsupported) = send(
        &router,
        Method::POST,
        "/api/processors/plan-rejection-abort/execute",
        Some(json!({"phase":"inputStep","messages":messages})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unsupported}");

    let (status, missing) = send(
        &router,
        Method::POST,
        "/api/processors/not-registered/execute",
        Some(json!({"phase":"inputStep","messages":messages})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing, json!({"error":"Processor not found"}));

    let (status, invalid) = send(
        &router,
        Method::POST,
        "/api/processors/plan-rejection-abort/execute",
        Some(json!({"phase":"inputStep","messages":[{"role":"developer","content":"forbidden role"}]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid, json!({"error":"Invalid request body"}));

    let (status, direct_llm) = send(
        &router,
        Method::POST,
        "/api/processors/plan-rejection-abort/execute",
        Some(json!({"phase":"llmRequest","messages":messages})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        direct_llm,
        json!({"error":"llmRequest phase cannot be executed directly. It runs on the provider prompt during an agent call."})
    );
    Ok(())
}
