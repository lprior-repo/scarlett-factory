use super::*;

#[tokio::test]
async fn generation_without_memory_returns_answer_without_thread_or_resource() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, response) = generate(&router, "stored-native-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);
    assert!(response.get("threadId").is_none(), "{response}");
    assert!(response.get("resourceId").is_none(), "{response}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], MODEL);
    assert!(!requests[0].to_string().contains("resourceId"));
    Ok(())
}

#[tokio::test]
async fn absent_model_settings_leave_provider_defaults_unset() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, response) = generate(&router, "stored-native-agent", Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], ANSWER);
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["model"], MODEL);
    assert!(requests[0].get("temperature").is_none());
    assert!(requests[0].get("top_p").is_none());
    Ok(())
}

#[tokio::test]
async fn model_settings_reach_provider_and_override_saved_defaults() -> Result<(), Box<dyn Error>> {
    use crate::units::contract::agent_api::stored_scope::test_support::{ORG, PROJECT};
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    sqlx::query(r#"UPDATE scarlett_agent_versions SET "defaultOptions"=$1 WHERE id='ver-stored-native' AND org_id=$2 AND project_id=$3"#)
        .bind(json!({"modelSettings":{"temperature":0.2,"topP":0.7}}))
        .bind(ORG).bind(PROJECT).execute(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    let (status, response) = generate(&router, "stored-native-agent", json!({"modelSettings":{"temperature":0.6}})).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let requests = provider.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["temperature"], json!(0.6));
    assert_eq!(requests[0]["top_p"], json!(0.7));
    assert_eq!(response["text"], ANSWER);
    Ok(())
}

#[test]
fn anthropic_keeps_valid_top_p_when_temperature_is_invalid() {
    let mut body = json!({});
    super::super::model_settings::apply(
        &json!({"modelSettings":{"temperature":"invalid","topP":0.7}}),
        &json!({}),
        super::super::AgentProvider::Native(scarlett_runtime::turn::turn_wire::WireKind::Anthropic),
        &mut body,
    );
    assert!(body.get("temperature").is_none());
    assert_eq!(body["top_p"], json!(0.7));
}

#[tokio::test]
async fn empty_and_absent_request_context_both_complete_generation() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    seed(&pool).await?;
    let provider = Loopback::start().await?;
    let router = provider.router(router);
    for options in [json!({"requestContext":{}}), json!({})] {
        let (status, response) = generate(&router, "stored-native-agent", options).await?;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["text"], ANSWER);
    }
    assert_eq!(provider.requests().len(), 2);
    Ok(())
}
