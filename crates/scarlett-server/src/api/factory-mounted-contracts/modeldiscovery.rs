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
    assert!(
        !providers
            .iter()
            .any(|provider| provider["id"] == "scarlett")
    );
    assert!(
        !providers
            .iter()
            .any(|provider| provider["envVar"] == "SCARLETT_GATEWAY_API_KEY")
    );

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

#[tokio::test]
async fn agent_providers_connected_status_reflects_nonempty_openai_key() -> TestResult {
    const CHILD_MARKER: &str = "SCARLETT_MODEL_DISCOVERY_CONNECTED_CHILD";
    const TEST_KEY: &str = "model-discovery-test-key";
    const TEST_NAME: &str = "agent_providers_connected_status_reflects_nonempty_openai_key";

    if let Some(expected) = std::env::var_os(CHILD_MARKER) {
        let expected = expected.to_string_lossy().parse::<bool>()?;
        assert_eq!(
            std::env::var_os("OPENAI_API_KEY").is_some_and(|key| !key.is_empty()),
            expected,
            "child process should have the requested OPENAI_API_KEY state"
        );

        let fx = fixture().await?;
        let router = router_for(&fx).await?;
        let (status, body) = send(&router, Method::GET, "/api/agents/providers", None).await?;

        assert_eq!(status, StatusCode::OK);
        assert!(!has_credential_fields(&body));
        let openai = body["providers"]
            .as_array()
            .and_then(|providers| providers.iter().find(|provider| provider["id"] == "openai"))
            .ok_or("provider response omitted OpenAI")?;
        assert_eq!(openai["connected"], json!(expected));
        assert!(
            !serde_json::to_string(&body)?.contains(TEST_KEY),
            "provider response must not disclose the configured API key"
        );
        return Ok(());
    }

    let (_, module) = module_path!()
        .split_once("::")
        .ok_or("missing test module path")?;
    let test_name = format!("{module}::{TEST_NAME}");
    for (expected, key) in [(false, None), (true, Some(TEST_KEY))] {
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command
            .args(["--exact", &test_name, "--nocapture"])
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?,
            )
            .env(CHILD_MARKER, expected.to_string())
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true");
        if let Some(key) = key {
            command.env("OPENAI_API_KEY", key);
        }
        let output =
            timeout(Duration::from_secs(60), command.kill_on_drop(true).output()).await??;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "provider connected-status case failed for OPENAI_API_KEY nonempty={expected}:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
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
