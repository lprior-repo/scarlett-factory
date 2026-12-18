use super::*;

#[tokio::test]
async fn mounted_agent_card_selects_the_requested_agent_without_a_model() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, card) = send(
        &router,
        Method::GET,
        "/api/.well-known/code-agent/agent-card.json",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{card}");
    assert_eq!(card["name"], "code-agent");
    assert_eq!(card["url"], "http://localhost/api/a2a/code-agent");
    assert_eq!(card["protocolVersion"], "0.3.0");
    assert_eq!(card["version"], "1.0");
    assert_eq!(card["provider"]["organization"], "Mastra");
    assert_eq!(card["provider"]["url"], "https://mastra.ai");
    assert_eq!(card["capabilities"]["streaming"], true);
    assert_eq!(card["defaultInputModes"], json!(["text/plain"]));
    assert!(
        card["description"]
            .as_str()
            .is_some_and(|text| text.contains("Mastra Code"))
    );

    let request = axum::http::Request::builder()
        .method(Method::GET)
        .uri("/api/.well-known/workflow-builder/agent-card.json")
        .header(axum::http::header::HOST, "localhost")
        .header("A2A-Version", "1.0")
        .body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router.clone(), request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let selected_card: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{selected_card}");
    assert_eq!(selected_card["name"], "workflow-builder");
    assert_eq!(selected_card["version"], "1.0");
    assert!(selected_card.get("url").is_none());
    assert_eq!(
        selected_card["supportedInterfaces"],
        json!([
            {"url":"http://localhost/api/a2a/workflow-builder","protocolBinding":"JSONRPC","protocolVersion":"0.3"},
            {"url":"http://localhost/api/a2a/workflow-builder","protocolBinding":"JSONRPC","protocolVersion":"1.0"}
        ])
    );
    assert!(
        selected_card["description"]
            .as_str()
            .is_some_and(|text| text.contains("Persisted workflow authoring contract"))
    );
    let skills = selected_card["skills"]
        .as_array()
        .ok_or("agent card skills are not an array")?;
    assert!(skills.iter().any(|skill| skill["id"] == "save-workflow"));

    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/.well-known/no-such-agent/agent-card.json",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(
        missing,
        json!({"error":"Agent with id no-such-agent not found"})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_a2a_task_lookup_returns_jsonrpc_error_for_selected_agent() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let request = axum::http::Request::builder()
        .method(Method::POST)
        .uri("/api/a2a/workflow-builder")
        .header(axum::http::header::HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header("A2A-Version", "1.0")
        .body(axum::body::Body::from(
            json!({
                "jsonrpc": "2.0",
                "id": 41,
                "method": "ListTasks",
                "params": {"pageSize": 10}
            })
            .to_string(),
        ))?;
    let response = tower::ServiceExt::oneshot(router.clone(), request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
    let response: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], 41);
    assert_eq!(response["result"]["tasks"], json!([]));
    assert_eq!(response["result"]["pageSize"], 10);
    assert_eq!(response["result"]["totalSize"], 0);
    assert!(response.get("error").is_none());

    let (status, error) = send(
        &router,
        Method::POST,
        "/api/a2a/code-agent",
        Some(json!({
            "jsonrpc": "2.0",
            "id": "missing-task-request",
            "method": "tasks/get",
            "params": {"id": "missing-task"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{error}");
    assert_eq!(error["jsonrpc"], "2.0");
    assert_eq!(error["id"], "missing-task-request");
    assert_eq!(error["error"]["code"], -32001);
    assert_eq!(error["error"]["message"], "Task not found: missing-task");
    assert!(error.get("result").is_none());

    let (status, missing_agent) = send(
        &router,
        Method::POST,
        "/api/a2a/no-such-agent",
        Some(json!({
            "jsonrpc": "2.0",
            "id": 42,
            "method": "tasks/list",
            "params": {"pageSize": 10}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_agent}");
    Ok(())
}

#[tokio::test]
async fn a2a_persists_generated_artifacts_and_streams_task_transitions() -> TestResult {
    use crate::units::factory_mastra_api_agent_generate::ProviderEndpointOverride;
    use axum::{Json, response::IntoResponse, routing::post};
    let fx = fixture().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider=Router::new().route("/v1/responses",post(|Json(input):Json<Value>|async move{
        let answer=if input["input"].to_string().contains("Where is the parcel?") {"In transit"}else{"Unknown request"};
        let output=json!({"id":"answer","status":"completed","output":[{"id":"item1","type":"message","role":"assistant","content":[{"type":"output_text","text":answer}]}],"usage":{"input_tokens":4,"output_tokens":2,"total_tokens":6}});
        if input["stream"]==true {
            let delta=json!({"type":"response.output_text.delta","item_id":"item1","delta":answer});
            let done=json!({"type":"response.completed","response":output});
            ([(header::CONTENT_TYPE,"text/event-stream")],format!("data: {delta}\n\ndata: {done}\n\n")).into_response()
        }else{Json(output).into_response()}
    }));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(ProviderEndpointOverride {
            base,
            key: "test-key".into(),
        }));
    let path = "/api/a2a/workflow-builder";
    let mut request = json!({"jsonrpc":"2.0","id":21,"method":"message/send","params":{"model":"openai/gpt-4o-mini","message":{"messageId":"new","role":"user","parts":[{"kind":"text","text":"Where is the parcel?"}]}}});
    let (status, reply) = send(&router, Method::POST, path, Some(request.clone())).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["result"]["status"]["state"], "completed", "{reply}");
    let id = reply["result"]["id"].as_str().ok_or("no task id")?;
    let get =
        json!({"jsonrpc":"2.0","id":22,"method":"tasks/get","params":{"id":id,"historyLength":0}});
    let (_, saved) = send(&router, Method::POST, path, Some(get.clone())).await?;
    assert_eq!(
        saved["result"]["artifacts"][0]["parts"][0]["text"], "In transit",
        "{saved}"
    );
    assert_eq!(saved["result"]["history"], json!([]));
    let (_, other) = send(&router, Method::POST, "/api/a2a/code-agent", Some(get)).await?;
    assert_eq!(other["error"]["code"], -32001);
    let (_, cancel) = send(
        &router,
        Method::POST,
        path,
        Some(json!({"jsonrpc":"2.0","id":23,"method":"tasks/cancel","params":{"id":id}})),
    )
    .await?;
    assert_eq!(cancel["error"]["code"], -32002);
    request["method"] = json!("message/stream");
    let (status, headers, bytes) = raw(&router, Method::POST, path, Some(request)).await?;
    server.abort();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/event-stream");
    let text = std::str::from_utf8(&bytes)?;
    let frames = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(frames[0]["result"]["status"]["state"], "working", "{text}");
    assert_eq!(
        frames[1]["result"]["artifact"]["parts"][0]["text"], "In transit",
        "{text}"
    );
    assert_eq!(
        frames[2]["result"]["status"]["state"], "completed",
        "{text}"
    );
    assert!(text.ends_with("data: [DONE]\n\n"));
    Ok(())
}
