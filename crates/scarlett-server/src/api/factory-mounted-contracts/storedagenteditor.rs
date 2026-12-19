use super::*;

#[tokio::test]
async fn mounted_stored_agent_preview_uses_scoped_draft_blocks_rules_and_variables() -> TestResult {
    use crate::units::factory_mastra_api_conversations::ConversationScope;

    let fx = fixture().await?;
    let scoped = router_for(&fx)
        .await?
        .layer(axum::Extension(ConversationScope(
            "mounted-resource".to_owned(),
        )));

    let id = "mounted-preview-scoped-block";
    let (status, created) = send(
        &scoped,
        Method::POST,
        "/api/stored/prompt-blocks",
        Some(json!({
            "id":id,
            "name":"Draft preview",
            "content":"Admin {{user.name}} {{unknown}} {{missing || 'fallback'}}",
            "rules":{"operator":"AND","conditions":[{"field":"user.role","operator":"equals","value":"admin"}]}
        })),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["status"], "draft");

    let (status, preview) = send(
        &scoped,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[
            {"type":"text","content":"Hello {{user.name}}"},
            {"type":"prompt_block_ref","id":id},
            {"type":"prompt_block_ref","id":"missing-prompt-block"},
            {"type":"prompt_block_ref","id":id,"rules":{"operator":"AND","conditions":[{"field":"user.role","operator":"equals","value":"guest"}]}},
            {"type":"prompt_block","content":"First {{items.0.name}} of {{items.length}}","rules":{"operator":"AND","conditions":[{"field":"items.length","operator":"greater_than","value":0},{"field":"items.0.name","operator":"equals","value":"Ada"}]}}
        ],"context":{"user":{"role":"admin","name":"Ada"},"items":[{"name":"Ada"}]}})),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(
        preview["result"],
        "Hello Ada\n\nAdmin Ada {{unknown}} fallback\n\nFirst Ada of 1"
    );

    let (_, not_matched) = send(
        &scoped,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[{"type":"prompt_block_ref","id":id}],"context":{"user":{"role":"guest","name":"Grace"}}})),
    ).await?;
    assert_eq!(not_matched["result"], "");

    let default_scope = router_for(&fx).await?;
    let (_, other_scope) = send(
        &default_scope,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[{"type":"prompt_block_ref","id":id}],"context":{"user":{"role":"admin","name":"Ada"}}})),
    )
    .await?;
    assert_eq!(other_scope["result"], "");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_agent_change_request_calls_provider_and_returns_provider_result()
-> TestResult {
    use axum::{Json, Router, extract::State, routing::post};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    let fx = fixture().await?;
    let captured = Arc::new(Mutex::new(Vec::<Value>::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let provider = Router::new()
        .route(
            "/v1/server/source-storage/github/change-requests",
            post(
                |State(captured): State<Arc<Mutex<Vec<Value>>>>, headers:HeaderMap, Json(input): Json<Value>| async move {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer mounted-provider-token");
                    captured.lock().await.push(input);
                    Json(json!({"id":42,"url":"https://github.com/example/repo/pull/42","ref":"mastra/mounted-change-agent"}))
                },
            ),
        )
        .with_state(Arc::clone(&captured));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await });
    let editor = crate::units::factory_mastra_api_stored_agents::editor::StoredAgentEditor::from_source_control(
        &endpoint,
        "mounted-provider-token",
        "./mastra/editor",
    )
    .ok_or("test source provider")?;
    let router = router_for(&fx).await?.layer(axum::Extension(editor));

    let id = "mounted-change-agent";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id,
            "name":"Mounted change agent",
            "instructions":"Persisted instructions",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "autoPublish":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let change_path = format!("/api/stored/agents/{id}/change-request");
    let (status, result) = send(
        &router,
        Method::POST,
        &change_path,
        Some(json!({"changeMessage":"  make change\n please ","userName":"Ada   Lovelace"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result,
        json!({"id":42,"url":"https://github.com/example/repo/pull/42","ref":"mastra/mounted-change-agent"})
    );
    let requests = captured.lock().await;
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]["title"],
        "Update mounted-change-agent agent override"
    );
    assert_eq!(
        requests[0]["body"],
        "Updates agents/mounted-change-agent.json from Mastra Studio."
    );
    assert_eq!(requests[0]["headRef"], "mastra/mounted-change-agent");
    assert_eq!(
        requests[0]["files"],
        json!([{
            "path":"mastra/editor/agents/mounted-change-agent.json",
            "content":"{\n  \"description\": null,\n  \"instructions\": \"Persisted instructions\",\n  \"model\": {\n    \"name\": \"gpt-4o-mini\",\n    \"provider\": \"openai\"\n  },\n  \"name\": \"Mounted change agent\"\n}\n",
            "message":"make change please by Ada Lovelace"
        }])
    );
    drop(requests);

    let (status, inspected) = send(
        &router,
        Method::POST,
        &change_path,
        Some(json!({"inspectOnly":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{inspected}");
    let requests = captured.lock().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["files"], json!([]));
    assert!(requests[1].get("body").is_none());
    drop(requests);
    let (status, missing) = send(
        &router,
        Method::POST,
        "/api/stored/agents/no-such-agent/change-request",
        Some(json!({"changeMessage":"Missing"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    assert_eq!(captured.lock().await.len(), 2);
    server.abort();
    Ok(())
}
