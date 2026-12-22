use super::*;

#[tokio::test]
async fn mounted_processor_catalog_details_and_provider_routes_match_consumer_contract()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, catalog) = send(&router, Method::GET, "/api/processors", None).await?;
    assert_eq!(status, StatusCode::OK, "{catalog}");
    for id in ["plan-rejection-abort", "agents-md-injector"] {
        assert_eq!(catalog[id]["id"], id, "{catalog}");
        assert_eq!(catalog[id]["phases"], json!(["inputStep"]), "{catalog}");
        assert_eq!(catalog[id]["isWorkflow"], false, "{catalog}");
        assert_eq!(catalog[id]["agentIds"], json!(["code-agent"]), "{catalog}");
        assert_eq!(
            catalog[id]["configurations"][0]["type"], "input",
            "{catalog}"
        );
    }
    assert_eq!(catalog["agents-md-injector"]["name"], "Agents.md Injector");
    assert_eq!(
        catalog["agents-md-injector"]["description"],
        "Injects AGENTS.md reminders when instruction file operations are detected"
    );

    let (status, detail) = send(
        &router,
        Method::GET,
        "/api/processors/plan-rejection-abort",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], "plan-rejection-abort");
    assert_eq!(detail["phases"], json!(["inputStep"]));
    assert_eq!(
        detail["configurations"],
        json!([{
            "agentId":"code-agent",
            "agentName":"Code Agent",
            "type":"input"
        }])
    );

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
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {body}");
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

    let (status, executed) = send(
        &router,
        Method::POST,
        "/api/processors/plan-rejection-abort/execute",
        Some(json!({"phase":"inputStep","messages":messages})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{executed}");
    assert_eq!(executed["success"], true);
    assert_eq!(executed["phase"], "inputStep");
    assert_eq!(executed["messages"], messages);
    assert_eq!(executed["messageList"]["messages"], messages);

    let (status, unsupported) = send(
        &router,
        Method::POST,
        "/api/processors/plan-rejection-abort/execute",
        Some(json!({"phase":"input","messages":messages})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        unsupported,
        json!({"error":"Processor does not support input phase"})
    );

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
