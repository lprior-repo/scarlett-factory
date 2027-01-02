use super::*;

const RESOURCE: &str = "memory-options-resource";
const PREPARE: &str = "/api/agents/stored-native-agent/prepare";
const STREAM: &str = "/api/agents/stored-native-agent/stream";

#[tokio::test]
async fn preparation_preserves_explicit_and_inherited_read_only_options() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let mut body = json!({"messages":PROMPT,"memory":{"thread":"prepare-options","resource":RESOURCE}});
    for expected in [None, Some(true), Some(false)] {
        if let Some(read_only) = expected {
            body["memory"]["options"] = json!({"readOnly":read_only});
        }
        let (status, response) = send(&router, Method::POST, PREPARE, Some(body.clone())).await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(
            response.pointer("/workflowInput/state/memoryConfig"),
            expected.map(|read_only| json!({"readOnly":read_only})).as_ref(),
        );
    }

    for (id, read_only) in [("scoped-reader", true), ("scoped-writer", false)] {
        let (status, response) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
            "id":id, "name":id, "instructions":"Answer briefly",
            "model":{"provider":"openai","name":MODEL}, "memory":{"type":"inline","config":{"options":{"readOnly":!read_only}}}
        }))).await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        let path = format!("/api/agents/{id}/prepare");
        let (status, response) = send(&router, Method::POST, &path, Some(json!({
            "messages":PROMPT, "requestContext":{"trace":"shared"},
            "memory":{"thread":{"id":"prepare-options"},"resource":RESOURCE,"options":{"readOnly":read_only}}
        }))).await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["workflowInput"]["state"]["memoryConfig"]["readOnly"], true);
    }
    Ok(())
}

#[tokio::test]
async fn reasoning_preparation_retains_configured_memory_without_thread() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, created) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
        "id":"reasoning-memory-options", "name":"Reasoning memory", "instructions":"Answer briefly",
        "model":{"provider":"openai","name":"o4-mini"},
        "memory":{"options":{"readOnly":true,"lastMessages":4}}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, response) = send(&router, Method::POST,
        "/api/agents/reasoning-memory-options/prepare", Some(json!({"messages":PROMPT}))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let prepared: Value = serde_json::from_slice(&serde_json::to_vec(&response["workflowInput"])?)?;
    assert_eq!(prepared["modelConfig"], json!({"provider":"openai","modelId":"o4-mini"}));
    assert_eq!(prepared["state"]["memoryConfig"], json!({"readOnly":true,"lastMessages":4}));
    assert!(prepared["state"].get("threadId").is_none());
    Ok(())
}

async fn streamed_finish(router: &Router, body: Value) -> Result<Value, Box<dyn Error>> {
    let response = send_raw(router, Method::POST, STREAM, Some(body)).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = tokio::time::timeout(
        Duration::from_secs(5),
        axum::body::to_bytes(response.into_body(), 64 * 1024),
    ).await??;
    let text = std::str::from_utf8(&bytes)?;
    let events = text.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
    assert!(events.iter().any(|event| event["type"] == "text-delta" && event["payload"]["text"] == ANSWER));
    assert!(!events.iter().any(|event| event["type"] == "error"), "{text}");
    events.into_iter().find(|event| event["type"] == "finish").ok_or_else(|| "missing finish".into())
}

#[tokio::test]
async fn stream_reports_thread_object_scope_and_persists_only_writable_metadata() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let metadata = json!({"topic":"handoff","priority":2});
    for (id, read_only) in [("stream-reader", true), ("stream-writer", false)] {
        let body = json!({"messages":PROMPT,"memory":{
            "thread":{"id":id,"metadata":metadata},"resource":RESOURCE,"options":{"readOnly":read_only}
        }});
        let (status, prepared) = send(&router, Method::POST, PREPARE, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{prepared}");
        let state: Value = serde_json::from_slice(&serde_json::to_vec(&prepared["workflowInput"]["state"])?)?;
        assert_eq!(state["threadId"], id);
        assert_eq!(state["resourceId"], RESOURCE);
        assert_eq!(state["memoryConfig"]["readOnly"], read_only);
        assert_eq!(state["threadMetadata"], metadata);
        let finish = streamed_finish(&router, json!({"messages":PROMPT,"memory":{
            "thread":{"id":id,"metadata":metadata},"resource":RESOURCE,"options":{"readOnly":read_only}
        }})).await?;
        assert!(finish["runId"].as_str().is_some_and(|id| !id.is_empty()));
        assert_eq!(finish["payload"]["threadId"], id);
        assert_eq!(finish["payload"]["resourceId"], RESOURCE);
        let path = format!("/api/memory/threads/{id}?resourceId={RESOURCE}");
        let (status, thread) = send(&router, Method::GET, &path, None).await?;
        if read_only {
            assert_eq!(status, StatusCode::NOT_FOUND, "{thread}");
        } else {
            assert_eq!(status, StatusCode::OK, "{thread}");
            assert_eq!(thread["metadata"], metadata);
        }
    }
    for thread in [json!("stream-string"), json!({"id":"stream-object"})] {
        let id = thread.as_str().or_else(|| thread["id"].as_str()).ok_or("thread ID")?;
        let (status, prepared) = send(&router, Method::POST, PREPARE, Some(json!({
            "messages":PROMPT,"memory":{"thread":thread,"resource":RESOURCE}
        }))).await?;
        assert_eq!(status, StatusCode::OK, "{prepared}");
        assert_eq!(prepared["workflowInput"]["state"]["threadId"], id);
        assert_eq!(prepared["workflowInput"]["state"]["resourceId"], RESOURCE);
        let finish = streamed_finish(&router, json!({"messages":PROMPT,"memory":{
            "thread":thread,"resource":RESOURCE
        }})).await?;
        assert_eq!(finish["payload"]["threadId"], id);
        assert_eq!(finish["payload"]["resourceId"], RESOURCE);
    }
    let finish = streamed_finish(&router, json!({"messages":PROMPT})).await?;
    assert!(finish["payload"].get("threadId").is_none());
    assert!(finish["payload"].get("resourceId").is_none());
    Ok(())
}

#[tokio::test]
async fn filtered_input_stays_in_provider_request_but_not_saved_memory() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let body = json!({"messages":[
        {"role":"user","content":"private context","metadata":{"remember":false}},
        {"role":"user","content":"retained context"}
    ],"memory":{"thread":"filter-test","resource":RESOURCE}});
    let (status, response) = send(&router, Method::POST, "/api/agents/stored-native-agent/generate", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let request = provider.requests().into_iter().next().ok_or("provider request")?.to_string();
    assert!(request.contains("private context"));
    assert!(request.contains("retained context"));
    let (status, memory) = send(&router, Method::GET,
        &format!("/api/memory/threads/filter-test/messages?resourceId={RESOURCE}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{memory}");
    let saved = memory.to_string();
    assert!(!saved.contains("private context"), "{saved}");
    assert!(saved.contains("retained context"), "{saved}");
    Ok(())
}

#[tokio::test]
async fn preparation_filters_server_owned_thread_metadata() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let body = |metadata| json!({"messages":PROMPT,"memory":{
        "thread":{"id":"prepare-metadata","metadata":metadata},"resource":RESOURCE
    }});
    let (status, response) = send(&router, Method::POST, PREPARE, Some(body(json!({
        "topic":"handoff","toolGrants":["shell"]
    })))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["state"]["threadMetadata"], json!({"topic":"handoff"}));
    let (status, response) = send(&router, Method::POST, PREPARE, Some(body(json!({
        "memoryTokenLimiter":42
    })))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["issues"][0]["field"], "memory.thread.metadata");
    let (status, thread) = send(&router, Method::GET, &format!("/api/memory/threads/prepare-metadata?resourceId={RESOURCE}"), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{thread}");
    Ok(())
}
