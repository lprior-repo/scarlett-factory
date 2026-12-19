use super::*;

const VOICE_FIXTURES: &str = include_str!("../../../../../rust/parity/sql/web-voice-fixtures.sql");
const FACTORY_ID: &str = "00000000-0000-4000-8000-000000000061";

#[path = "voiceprovider.rs"]
mod voiceprovider;

#[tokio::test]
async fn mounted_voice_settings_are_persisted_per_scope_and_drive_voice_routes() -> TestResult {
    let fx = fixture().await?;
    sqlx::raw_sql(VOICE_FIXTURES).execute(&fx.pool).await?;
    let router = router_for(&fx).await?;

    let (status, initial) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial["scope"], "user");
    assert_eq!(initial["selected"], Value::Null);
    assert_eq!(
        initial["effective"],
        json!({"provider":"openai","model":"whisper-1"})
    );
    assert_eq!(
        initial["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["provider"] == "openai")
            .unwrap()["saved"],
        true
    );
    assert_eq!(
        initial["keys"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["provider"] == "groq")
            .unwrap()["saved"],
        false
    );

    let (status, saved) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"groq","model":"whisper-large-v3"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        saved["selected"],
        json!({"provider":"groq","model":"whisper-large-v3"})
    );
    assert_eq!(saved["effective"], Value::Null);

    let (status, reread) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reread["selected"], saved["selected"]);
    assert_eq!(reread["effective"], saved["effective"]);

    let factory_path = format!("/web/voice/settings?factoryId={FACTORY_ID}");
    let (status, factory_initial) = send(&router, Method::GET, &factory_path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(factory_initial["scope"], "factory");
    assert!(factory_initial["keys"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["provider"] == "groq" && row["saved"] == true)
    }));
    assert_eq!(factory_initial["selected"], Value::Null);
    assert_eq!(
        factory_initial["effective"],
        json!({"provider":"groq","model":"whisper-large-v3-turbo"})
    );

    let (status, factory_saved) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"factoryId":FACTORY_ID,"provider":"groq","model":"whisper-large-v3"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(factory_saved["scope"], "factory");
    assert_eq!(
        factory_saved["selected"],
        json!({"provider":"groq","model":"whisper-large-v3"})
    );

    let (status, factory_reread) = send(&router, Method::GET, &factory_path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(factory_reread["selected"], factory_saved["selected"]);
    let (status, user_reread) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(user_reread["selected"], saved["selected"]);

    let (status, cleared) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":null})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cleared["selected"], Value::Null);
    assert_eq!(
        cleared["effective"],
        json!({"provider":"openai","model":"whisper-1"})
    );

    let (status, invalid) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"not-a-provider","model":"whisper-1"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid, json!({"error":"Expected { provider, model }."}));

    let (status, missing_factory) = send(
        &router,
        Method::GET,
        "/web/voice/settings?factoryId=00000000-0000-4000-8000-000000000099",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing_factory,
        json!({"error":"factory_project_not_found"})
    );

    let (status, live) = send(&router, Method::POST, "/web/voice/live-session", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live, json!({"mode":"batch"}));

    let (status, non_audio) = send(&router, Method::POST, "/web/voice/transcribe", None).await?;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(non_audio, json!({"error":"Expected an audio recording."}));

    let request = Request::builder()
        .method(Method::POST)
        .uri("/web/voice/transcribe")
        .header(axum::http::header::HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "audio/wav")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"error":"Recording is empty."})
    );

    let (status, factory_live) = send(
        &router,
        Method::POST,
        "/web/voice/live-session?factoryId=00000000-0000-4000-8000-000000000061",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(factory_live, json!({"mode":"batch"}));

    let (status, _) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"groq","model":"whisper-large-v3"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, missing_key) =
        send(&router, Method::POST, "/web/voice/live-session", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_key["error"],
        "Voice input needs a groq API key. Add one or pick another model in Settings → Models → Voice input."
    );

    let request = Request::builder()
        .method(Method::POST)
        .uri("/web/voice/transcribe")
        .header(axum::http::header::HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "audio/wav")
        .body(Body::from("synthetic audio"))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({"error":"Voice input needs a groq API key. Add one or pick another model in Settings → Models → Voice input."})
    );

    Ok(())
}

#[tokio::test]
async fn mounted_channel_accounts_get_reports_unregistered_state() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, accounts) = send(&router, Method::GET, "/web/channel-accounts", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        accounts,
        json!({"accounts":[],"canConnect":false,"reason":"not_registered"})
    );
    Ok(())
}
