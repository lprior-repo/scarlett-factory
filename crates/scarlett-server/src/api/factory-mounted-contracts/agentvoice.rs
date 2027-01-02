use super::agentvoiceparity::{PROJECT, seed_project, voice};
use super::*;

const VOICE_FIXTURES: &str = include_str!("voice-fixtures.sql");

#[tokio::test]
async fn mounted_voice_reads_and_speak_listen_variants_resolve_without_a_provider() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx).await?;
    let router = router_for(&fx).await?;
    for (path, expected) in [
        ("/api/agents/code-agent/voice/speakers", json!([])),
        (
            "/api/agents/code-agent/voice/listener",
            json!({"enabled": false}),
        ),
    ] {
        let (status, body) = voice(&router, Some(PROJECT), Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body, expected, "{path}");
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
        let (status, response) =
            voice(&router, Some(PROJECT), Method::POST, path, Some(body)).await?;
        let expected = if path.ends_with("/speak") {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        assert_eq!(status, expected, "{path}: {response}");
        assert_eq!(
            response,
            json!({"error": "No voice provider configured"}),
            "{path}"
        );
    }

    for path in [
        "/api/agents/no-such-agent/voice/speakers",
        "/api/agents/no-such-agent/voice/listener",
    ] {
        let (status, body) = voice(&router, Some(PROJECT), Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert_eq!(
            body,
            json!({"error": "Agent with id no-such-agent not found"})
        );
    }
    Ok(())
}

#[tokio::test]
async fn voice_settings_requests_never_initialize_schema() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_live_mint_quota_slots")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_live_mint_quota")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_settings")
        .execute(&fx.pool)
        .await?;
    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    sqlx::query("DROP TABLE public.voice_settings")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;

    let (status, settings) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK, "{settings}");
    assert_eq!(settings["selected"], Value::Null);

    let (status, _) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"openai","model":"whisper-1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.voice_settings') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(!table_exists);
    Ok(())
}

#[tokio::test]
async fn voice_startup_migration_is_idempotent_and_preserves_saved_settings() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_live_mint_quota_slots")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_live_mint_quota")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_settings")
        .execute(&fx.pool)
        .await?;
    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    let fresh_tables: (bool, bool, bool) = sqlx::query_as(
        "SELECT to_regclass('public.voice_settings') IS NOT NULL, to_regclass('public.voice_live_mint_quota') IS NOT NULL, to_regclass('public.voice_live_mint_quota_slots') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(fresh_tables, (true, true, true));
    sqlx::query("DROP TABLE public.voice_live_mint_quota_slots")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE public.voice_live_mint_quota")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE public.voice_settings")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TABLE voice_settings (id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, provider text NOT NULL, model text NOT NULL, updated_at timestamptz NOT NULL)")
        .execute(&fx.pool)
        .await?;
    sqlx::query("INSERT INTO voice_settings (id, org_id, user_id, provider, model, updated_at) VALUES (gen_random_uuid(), 'local', 'local', 'openai', 'whisper-1', now())")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TABLE voice_live_mint_quota (org_id text NOT NULL, user_id text NOT NULL, reservation_id uuid PRIMARY KEY DEFAULT gen_random_uuid(), reserved_at timestamptz NOT NULL DEFAULT NOW(), committed_at timestamptz)")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TABLE voice_live_mint_quota_slots (org_id text NOT NULL, user_id text NOT NULL, slot smallint NOT NULL, committed_at timestamptz, PRIMARY KEY (org_id, user_id, slot))")
        .execute(&fx.pool)
        .await?;
    sqlx::query("INSERT INTO voice_live_mint_quota_slots (org_id, user_id, slot, committed_at) VALUES ('legacy', 'user', 0, now())")
        .execute(&fx.pool)
        .await?;

    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    let saved: (String, String) = sqlx::query_as(
        "SELECT provider, model FROM voice_settings WHERE org_id = 'local' AND user_id = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(saved, ("openai".to_owned(), "whisper-1".to_owned()));

    let quota_tables: (bool, bool) = sqlx::query_as(
        "SELECT to_regclass('public.voice_live_mint_quota') IS NOT NULL, to_regclass('public.voice_live_mint_quota_slots') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(quota_tables, (true, true));
    let older_slot: (bool, bool) = sqlx::query_as(
        "SELECT reservation_id IS NULL, reserved_until IS NULL FROM voice_live_mint_quota_slots WHERE org_id = 'legacy' AND user_id = 'user' AND slot = 0",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(older_slot, (true, true));
    Ok(())
}

#[tokio::test]
async fn configured_voice_listener_get_does_not_initialize_voice_settings_schema() -> TestResult {
    let fx = fixture().await?;
    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    sqlx::raw_sql(VOICE_FIXTURES).execute(&fx.pool).await?;
    sqlx::query("DROP TABLE public.voice_settings")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;

    let (status, response) = voice(
        &router,
        Some(PROJECT),
        Method::GET,
        "/api/agents/code-agent/voice/listener",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response, json!({"enabled":true}));

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.voice_settings') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(!table_exists);
    Ok(())
}

#[tokio::test]
async fn mounted_voice_speak_and_listen_validate_bodies_before_provider_resolution() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx).await?;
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
        let (status, response) =
            voice(&router, Some(PROJECT), Method::POST, path, Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(response, expected, "{path}");
    }

    let (status, response) = voice(
        &router,
        Some(PROJECT),
        Method::POST,
        "/api/agents/code-agent/voice/speak",
        Some(json!({"text": ""})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(response, json!({"error": "text is required"}));

    for audio in [json!(null), json!(false), json!(0), json!("")] {
        let (status, response) = voice(
            &router,
            Some(PROJECT),
            Method::POST,
            "/api/agents/code-agent/voice/listen",
            Some(json!({"audio": audio})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(response, json!({"error": "Audio data is required"}));
    }

    let (status, missing_agent) = voice(
        &router,
        Some(PROJECT),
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
    seed_project(&fx).await?;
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
        let (status, response) = voice(
            &router,
            Some(PROJECT),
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
