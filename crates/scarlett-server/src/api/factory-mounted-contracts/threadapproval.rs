use super::*;

#[tokio::test]
async fn mounted_send_tool_approval_executes_a_persisted_tool_once() -> TestResult {
    use crate::units::factory_scarlett_api_agent_generate::ProviderEndpointOverride;
    use axum::{Json, routing::post};

    let fx = fixture().await?;
    let thread_id = "send-approval-positive-thread";
    let (status, created) = send(
        &router_for(&fx).await?,
        Method::POST,
        "/api/memory/threads?agentId=code-agent",
        Some(json!({"threadId":thread_id,"resourceId":"local","title":"Approval test"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let captured = requests.clone();
    let continued = std::sync::Arc::new(tokio::sync::Notify::new());
    let completion = continued.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new().route(
        "/v1/responses",
        post(move |Json(input): Json<Value>| {
            let captured = captured.clone();
            let completion = completion.clone();
            async move {
                let is_continuation = input["input"].as_array().is_some_and(|items| {
                    items.iter().any(|item| item["type"] == "function_call_output")
                });
                captured.lock().unwrap().push(input);
                let output = if is_continuation {
                    completion.notify_one();
                    json!([{"id":"approval-reply","type":"message","role":"assistant","content":[{"type":"output_text","text":"Task saved."}]}])
                } else {
                    json!([{"id":"approval-call-item","call_id":"approval-call","type":"function_call","name":"task_write","arguments":"{\"tasks\":[{\"id\":\"approved-task\",\"content\":\"Persist approved task\",\"status\":\"pending\",\"activeForm\":\"Persisting approved task\"}]}","status":"completed"}])
                };
                let response = json!({"id":"approval-response","status":"completed","output":output,"usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}});
                let frames = if is_continuation {
                    vec![
                        json!({"type":"response.output_text.delta","item_id":"approval-reply","delta":"Task saved."}),
                        json!({"type":"response.completed","response":response}),
                    ]
                } else {
                    let item = &response["output"][0];
                    vec![
                        json!({"type":"response.output_item.added","output_index":0,"item":{"id":item["id"],"call_id":item["call_id"],"type":"function_call","name":item["name"],"arguments":"","status":"in_progress"}}),
                        json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":item["id"],"delta":item["arguments"]}),
                        json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":item["id"],"arguments":item["arguments"]}),
                        json!({"type":"response.output_item.done","output_index":0,"item":item}),
                        json!({"type":"response.completed","response":response}),
                    ]
                };
                let mut body = frames
                    .iter()
                    .map(|frame| format!("data: {frame}\n\n"))
                    .collect::<String>();
                body.push_str("data: [DONE]\n\n");
                ([(header::CONTENT_TYPE, "text/event-stream")], body)
            }
        }),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, provider).await;
    });
    let endpoint = ProviderEndpointOverride {
        base,
        key: "local-approval-test".into(),
    };
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(endpoint.clone()));
    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        "/api/agents/code-agent/stream",
        Some(json!({
            "runId":"send-approval-positive-run",
            "model":"openai/gpt-4o-mini",
            "messages":[{"role":"user","content":"Write the task"}],
            "activeTools":["task_write"],
            "requireToolApproval":true,
            "memory":{"thread":thread_id,"resource":"local"}
        })),
    )
    .await?;
    let initial = String::from_utf8(bytes.to_vec())?;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert!(initial.contains("tool-call-approval"), "{initial}");
    assert!(!initial.contains("tool-result"), "{initial}");
    let absent = sqlx::query_scalar::<_, String>(
        r#"SELECT "value"::text FROM scarlett_thread_state WHERE "threadId"=$1 AND "type"='task'"#,
    )
    .bind(thread_id)
    .fetch_optional(&fx.pool)
    .await?;
    assert!(
        absent.is_none(),
        "a suspended tool must not persist its effect"
    );

    drop(router);
    let router = router_for(&fx).await?.layer(axum::Extension(endpoint));
    let (status, foreign) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/send-tool-approval",
        Some(json!({"resourceId":"foreign","threadId":thread_id,"toolCallId":"approval-call","approved":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{foreign}");

    for (field, value) in [
        ("threadId", json!("")),
        ("toolCallId", json!("")),
        ("resourceId", json!("")),
        ("resumeData", json!([true])),
    ] {
        let mut body = json!({"threadId":thread_id,"toolCallId":"approval-call","resourceId":"local","approved":true});
        body[field] = value;
        let (status, reply) = send(
            &router,
            Method::POST,
            "/api/agents/code-agent/send-tool-approval",
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {reply}");
    }
    let resumed = continued.notified();
    let (status, accepted) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/send-tool-approval",
        Some(json!({"resourceId":"local","threadId":thread_id,"toolCallId":"approval-call","approved":true,"resumeData":{"note":"approved"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["accepted"], true, "{accepted}");
    assert_eq!(accepted["runId"], "send-approval-positive-run");
    assert_eq!(accepted["toolCallId"], "approval-call");
    timeout(Duration::from_secs(5), resumed).await?;

    let persisted = sqlx::query_scalar::<_, String>(
        r#"SELECT "value"::text FROM scarlett_thread_state WHERE "threadId"=$1 AND "type"='task'"#,
    )
    .bind(thread_id)
    .fetch_optional(&fx.pool)
    .await?
    .ok_or("approved task effect was not persisted")?;
    let persisted: Value = serde_json::from_str(&persisted)?;
    assert_eq!(persisted.as_array().map(Vec::len), Some(1));
    assert_eq!(persisted[0]["id"], "approved-task");
    assert_eq!(persisted[0]["content"], "Persist approved task");

    let (status, replay) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/send-tool-approval",
        Some(json!({"resourceId":"local","threadId":thread_id,"toolCallId":"approval-call","approved":true})),
    )
    .await?;
    assert!(
        !status.is_success(),
        "a consumed decision must be rejected: {replay}"
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    server.abort();
    Ok(())
}
