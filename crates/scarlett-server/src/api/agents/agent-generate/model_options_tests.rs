use super::*;

#[tokio::test]
async fn preparation_projects_enabled_models_in_order_and_respects_override() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, created) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
        "id":"ordered-models", "name":"Ordered models", "instructions":"Answer briefly",
        "model":{"provider":"openai","name":MODEL},
        "modelList":[
            {"id":"disabled","provider":"openai","modelId":OVERRIDE_MODEL,"enabled":false,"maxRetries":3},
            {"id":"primary","provider":"openai","modelId":MODEL,"enabled":true,"maxRetries":2},
            {"id":"backup","provider":"anthropic","modelId":"claude-3-5-haiku","enabled":true,"maxRetries":0}
        ]
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let path = "/api/agents/ordered-models/prepare";
    let (status, response) = send(&router, Method::POST, path, Some(json!({"messages":PROMPT}))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let prepared = &response["workflowInput"];
    assert_eq!(prepared["modelConfig"], json!({"provider":"openai","modelId":MODEL}));
    assert_eq!(prepared["modelList"], json!([
        {"id":"primary","config":{"provider":"openai","modelId":MODEL},"maxRetries":2},
        {"id":"backup","config":{"provider":"anthropic","modelId":"claude-3-5-haiku"},"maxRetries":0}
    ]));
    let (status, response) = send(&router, Method::POST, path, Some(json!({
        "messages":PROMPT,"model":format!("openai/{OVERRIDE_MODEL}")
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["workflowInput"]["modelConfig"], json!({"provider":"openai","modelId":OVERRIDE_MODEL}));
    assert!(response["workflowInput"].get("modelList").is_none());
    Ok(())
}
