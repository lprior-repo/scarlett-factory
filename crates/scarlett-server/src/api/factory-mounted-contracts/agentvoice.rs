use super::*;

const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";

#[tokio::test]
async fn mounted_voice_reads_and_speak_listen_variants_resolve_without_a_provider() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let unavailable = json!({"error": NO_MODEL_ERROR});

    for path in [
        "/api/agents/code-agent/voice/speakers",
        "/api/agents/code-agent/speakers",
        "/api/agents/code-agent/voice/listener",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}: {body}");
        assert_eq!(body, unavailable, "{path}");
    }

    for (path, body) in [
        (
            "/api/agents/code-agent/voice/speak",
            json!({"text": "hello", "speakerId": ""}),
        ),
        (
            "/api/agents/code-agent/voice/speak",
            json!({"text": "hello", "speakerId": "alloy", "options": {"speaker": "nova", "speed": 1.2}}),
        ),
        (
            "/api/agents/code-agent/speak",
            json!({"text": "hello", "options": {"speaker": "nova"}}),
        ),
        (
            "/api/agents/code-agent/voice/listen",
            json!({"audio": "aGVsbG8=", "options": {"language": "en"}}),
        ),
        (
            "/api/agents/code-agent/listen",
            json!({"audio": "aGVsbG8="}),
        ),
    ] {
        let (status, response) = send(&router, Method::POST, path, Some(body)).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{path}: {response}"
        );
        assert_eq!(response, unavailable, "{path}");
    }

    for path in [
        "/api/agents/no-such-agent/voice/speakers",
        "/api/agents/no-such-agent/voice/listener",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert_eq!(
            body,
            json!({"error": "Agent with id no-such-agent not found"})
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_voice_speak_and_listen_validate_bodies_before_provider_resolution() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let invalid = |field: &str, message: &str| json!({"error": "Invalid request body", "issues": [{"field": field, "message": message}]});

    for (path, body, expected) in [
        (
            "/api/agents/code-agent/voice/speak",
            json!({}),
            invalid("text", "Invalid input: expected string, received undefined"),
        ),
        (
            "/api/agents/code-agent/voice/speak",
            json!({"text": 5}),
            invalid("text", "Invalid input: expected string, received number"),
        ),
        (
            "/api/agents/code-agent/speak",
            json!({"text": "hello", "speakerId": 7}),
            invalid(
                "speakerId",
                "Invalid input: expected string, received number",
            ),
        ),
        (
            "/api/agents/code-agent/voice/speak",
            json!({"text": "hello", "options": []}),
            invalid("options", "Invalid input: expected object, received array"),
        ),
        (
            "/api/agents/code-agent/speak",
            json!({"text": "hello", "options": {"speaker": false}}),
            invalid(
                "options.speaker",
                "Invalid input: expected string, received boolean",
            ),
        ),
        (
            "/api/agents/code-agent/voice/listen",
            json!({}),
            invalid(
                "audio",
                "Invalid input: expected nonoptional, received undefined",
            ),
        ),
        (
            "/api/agents/code-agent/listen",
            json!({"audio": "aGVsbG8=", "options": []}),
            invalid("options", "Invalid input: expected record, received array"),
        ),
    ] {
        let (status, response) = send(&router, Method::POST, path, Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(response, expected, "{path}");
    }

    let (status, response) = send(
        &router,
        Method::POST,
        "/api/agents/code-agent/voice/speak",
        Some(json!({"text": ""})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response, json!({"error": "text is required"}));

    for audio in [json!(null), json!(false), json!(0), json!("")] {
        let (status, response) = send(
            &router,
            Method::POST,
            "/api/agents/code-agent/voice/listen",
            Some(json!({"audio": audio})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(response, json!({"error": "Audio data is required"}));
    }

    let (status, missing_agent) = send(
        &router,
        Method::POST,
        "/api/agents/no-such-agent/voice/speak",
        Some(json!({"text": "hello"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing_agent,
        json!({"error": "Agent with id no-such-agent not found"})
    );
    Ok(())
}
