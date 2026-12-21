use super::*;

const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";
const VOICE_FIXTURES: &str = include_str!("../../../../../rust/parity/sql/web-voice-fixtures.sql");

#[tokio::test]
async fn mounted_voice_reads_and_speak_listen_variants_resolve_without_a_provider() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let unavailable = json!({"error": NO_MODEL_ERROR});

    for path in [
        "/api/agents/code-agent/voice/speakers",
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
            "/api/agents/code-agent/voice/speak",
            json!({"text": "hello", "options": {"speaker": "nova"}}),
        ),
        (
            "/api/agents/code-agent/voice/listen",
            json!({"audio": "aGVsbG8=", "options": {"language": "en"}}),
        ),
        (
            "/api/agents/code-agent/voice/listen",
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
async fn voice_listener_get_does_not_initialize_voice_settings_schema() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE public.voice_settings")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/agents/code-agent/voice/listener",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response, json!({"error": NO_MODEL_ERROR}));

    let (status, settings) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["selected"], Value::Null);

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.voice_settings') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(!table_exists);

    let (status, saved) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"openai","model":"whisper-1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        saved["selected"],
        json!({"provider":"openai","model":"whisper-1"})
    );
    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.voice_settings') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(table_exists);
    Ok(())
}

#[tokio::test]
async fn configured_voice_listener_get_does_not_initialize_voice_settings_schema() -> TestResult {
    let fx = fixture().await?;
    sqlx::raw_sql(VOICE_FIXTURES).execute(&fx.pool).await?;
    sqlx::query("DROP TABLE public.voice_settings")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;

    let (status, response) = send(
        &router,
        Method::GET,
        "/api/agents/code-agent/voice/listener",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response, json!({"enabled":true}));

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.voice_settings') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(!table_exists);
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
            "/api/agents/code-agent/voice/speak",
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
            "/api/agents/code-agent/voice/speak",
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
            "/api/agents/code-agent/voice/listen",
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

#[tokio::test]
async fn mounted_voice_malformed_audio_is_rejected_before_model_selection() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for (body, message) in [
        (json!({"audio": "!invalid"}), "Invalid audio data."),
        (json!({"audio": [1, 256]}), "Invalid audio data."),
        (
            json!({"audio": {"type": "Buffer", "data": [1, -1]}}),
            "Invalid audio data.",
        ),
        (json!({"audio": []}), "Invalid audio data."),
        (
            json!({"audio": "AQID", "options": {"filetype": "../evil"}}),
            "Unsupported audio file type.",
        ),
    ] {
        let (status, response) = send(
            &router,
            Method::POST,
            "/api/agents/code-agent/voice/listen",
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
        assert_eq!(response, json!({"error": message}));
    }
    Ok(())
}
