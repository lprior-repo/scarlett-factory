use super::*;

#[tokio::test]
async fn embedders_returns_concrete_local_model_metadata() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(&router, Method::GET, "/api/embedders", None).await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "embedders": [
                {
                    "id": "openai/text-embedding-3-small",
                    "provider": "openai",
                    "name": "text-embedding-3-small",
                    "description": "OpenAI text-embedding-3-small model",
                    "dimensions": 1536,
                    "maxInputTokens": 8191
                },
                {
                    "id": "openai/text-embedding-3-large",
                    "provider": "openai",
                    "name": "text-embedding-3-large",
                    "description": "OpenAI text-embedding-3-large model",
                    "dimensions": 3072,
                    "maxInputTokens": 8191
                },
                {
                    "id": "openai/text-embedding-ada-002",
                    "provider": "openai",
                    "name": "text-embedding-ada-002",
                    "description": "OpenAI text-embedding-ada-002 model",
                    "dimensions": 1536,
                    "maxInputTokens": 8191
                },
                {
                    "id": "google/gemini-embedding-001",
                    "provider": "google",
                    "name": "gemini-embedding-001",
                    "description": "Google gemini-embedding-001 model",
                    "dimensions": 768,
                    "maxInputTokens": 2048
                }
            ]
        })
    );
    assert!(!has_credential_fields(&body));
    Ok(())
}

#[tokio::test]
async fn agent_providers_returns_local_configuration_metadata_without_credentials() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(&router, Method::GET, "/api/agents/providers", None).await?;

    assert_eq!(status, StatusCode::OK);
    let providers = body["providers"]
        .as_array()
        .ok_or("provider response omitted providers array")?;
    assert!(!has_credential_fields(&body));

    let external_providers_blocked = matches!(
        std::env::var("AUTO_BLOCK_EXTERNAL_PROVIDERS").as_deref(),
        Ok("true" | "1")
    );
    if external_providers_blocked {
        assert!(providers.is_empty());
        return Ok(());
    }

    let openai = providers
        .iter()
        .find(|provider| provider["id"] == "openai")
        .ok_or("provider response omitted OpenAI")?;
    assert_eq!(openai["name"], "OpenAI");
    assert_eq!(openai["label"], "OpenAI");
    assert_eq!(openai["envVar"], "OPENAI_API_KEY");
    assert_eq!(openai["docUrl"], "https://platform.openai.com/docs/models");
    assert!(openai["connected"].is_boolean());
    assert!(
        openai["models"]
            .as_array()
            .is_some_and(|models| models.iter().any(|model| model == "gpt-4o-mini"))
    );
    assert_eq!(openai["modelReleaseDates"]["gpt-4o-mini"], "2024-07-18");
    Ok(())
}

fn has_credential_fields(value: &Value) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            matches!(key.as_str(), "apiKey" | "secret" | "token" | "credentials")
                || has_credential_fields(value)
        }),
        Value::Array(values) => values.iter().any(has_credential_fields),
        _ => false,
    }
}
