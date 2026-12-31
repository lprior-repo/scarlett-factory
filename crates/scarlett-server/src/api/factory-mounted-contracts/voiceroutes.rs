use super::super::factory_web_voice::{
    PersistentReserveError, Scope, VOICE_REQUESTS_PER_MINUTE, ensure_schema,
    reserve_persistent_rate_limit,
};
use super::*;

const VOICE_FIXTURES: &str = include_str!("voice-fixtures.sql");
const FACTORY_ID: &str = "00000000-0000-4000-8000-000000000061";

#[path = "voiceprovider.rs"]
mod voiceprovider;

#[tokio::test]
async fn mounted_voice_settings_are_persisted_per_scope_and_drive_voice_routes() -> TestResult {
    let fx = fixture().await?;
    ensure_schema(&fx.pool).await?;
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
        .header("origin", "http://localhost")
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
        .header("origin", "http://localhost")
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
async fn mounted_voice_live_quota_reservations_are_atomic_across_concurrent_requests() -> TestResult
{
    let fx = fixture().await?;
    let scope_id = uuid::Uuid::new_v4();
    let scope = Scope {
        name: "user",
        user_keys: true,
        org_id: format!("voice-quota-concurrent-org:{scope_id}"),
        user_id: "voice-quota-concurrent-user".to_owned(),
    };
    ensure_schema(&fx.pool).await?;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&fx.url)
        .await?;
    let attempts = (0..40).map(|_| {
        let pool = pool.clone();
        let scope = scope.clone();
        async move { reserve_persistent_rate_limit(&pool, &scope).await }
    });
    let results = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        futures_util::future::join_all(attempts),
    )
    .await?;
    let limited = results
        .iter()
        .filter(|result| matches!(result, Err(PersistentReserveError::Limited(_))))
        .count();
    let reservations = results
        .into_iter()
        .filter_map(Result::ok)
        .collect::<Vec<_>>();
    assert_eq!(reservations.len(), VOICE_REQUESTS_PER_MINUTE);
    assert_eq!(limited, 40 - VOICE_REQUESTS_PER_MINUTE);
    for mut reservation in reservations {
        reservation.commit().await?;
    }
    assert!(matches!(
        reserve_persistent_rate_limit(&fx.pool, &scope).await,
        Err(PersistentReserveError::Limited(_))
    ));
    sqlx::query("DELETE FROM voice_live_mint_quota WHERE org_id = $1 AND user_id = $2")
        .bind(&scope.org_id)
        .bind(&scope.user_id)
        .execute(&fx.pool)
        .await?;
    sqlx::query("DELETE FROM voice_live_mint_quota_slots WHERE org_id = $1 AND user_id = $2")
        .bind(&scope.org_id)
        .bind(&scope.user_id)
        .execute(&fx.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_voice_live_quota_cancellation_releases_its_reservation() -> TestResult {
    let fx = fixture().await?;
    ensure_schema(&fx.pool).await?;
    let scope = Scope {
        name: "user",
        user_keys: true,
        org_id: format!("voice-quota-cancel-org:{}", uuid::Uuid::new_v4()),
        user_id: "voice-quota-cancel-user".to_owned(),
    };
    let pool = fx.pool.clone();
    let task_scope = scope.clone();
    let (reserved_tx, reserved_rx) = tokio::sync::oneshot::channel();
    let mint_task = tokio::spawn(async move {
        let reservation = reserve_persistent_rate_limit(&pool, &task_scope)
            .await
            .expect("reservation before cancellation");
        let _ = reserved_tx.send(());
        std::future::pending::<()>().await;
        drop(reservation);
    });
    reserved_rx.await?;
    let slots: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM voice_live_mint_quota_slots WHERE org_id = $1 AND user_id = $2",
    )
    .bind(&scope.org_id)
    .bind(&scope.user_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(slots, VOICE_REQUESTS_PER_MINUTE as i64);

    for _ in 1..VOICE_REQUESTS_PER_MINUTE {
        let mut reservation = reserve_persistent_rate_limit(&fx.pool, &scope)
            .await
            .expect("persistent reservation while quota remains");
        reservation.commit().await?;
    }
    mint_task.abort();
    let _ = mint_task.await;

    let mut after_cancel = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            match reserve_persistent_rate_limit(&fx.pool, &scope).await {
                Ok(reservation) => return Ok(reservation),
                Err(PersistentReserveError::Limited(_)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await?
    .expect("cancelled persistent reservation released");
    after_cancel.commit().await?;
    assert!(matches!(
        reserve_persistent_rate_limit(&fx.pool, &scope).await,
        Err(PersistentReserveError::Limited(_))
    ));
    sqlx::query("DELETE FROM voice_live_mint_quota WHERE org_id = $1 AND user_id = $2")
        .bind(&scope.org_id)
        .bind(&scope.user_id)
        .execute(&fx.pool)
        .await?;
    sqlx::query("DELETE FROM voice_live_mint_quota_slots WHERE org_id = $1 AND user_id = $2")
        .bind(&scope.org_id)
        .bind(&scope.user_id)
        .execute(&fx.pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_voice_live_quota_survives_handler_restart_and_releases_failed_mints() -> TestResult
{
    let fx = fixture().await?;
    ensure_schema(&fx.pool).await?;
    let scope = Scope {
        name: "user",
        user_keys: true,
        org_id: format!("voice-quota-restart-org:{}", uuid::Uuid::new_v4()),
        user_id: "voice-quota-restart-user".to_owned(),
    };
    let mut initial = reserve_persistent_rate_limit(&fx.pool, &scope)
        .await
        .expect("initial persistent reservation");
    initial.commit().await?;

    let restarted_pool = sqlx::PgPool::connect(&fx.url).await?;
    for _ in 1..VOICE_REQUESTS_PER_MINUTE {
        let mut reservation = reserve_persistent_rate_limit(&restarted_pool, &scope)
            .await
            .expect("persistent quota after handler restart");
        reservation.commit().await?;
    }
    assert!(matches!(
        reserve_persistent_rate_limit(&restarted_pool, &scope).await,
        Err(PersistentReserveError::Limited(_))
    ));
    restarted_pool.close().await;

    let failed_scope = Scope {
        name: "user",
        user_keys: true,
        org_id: format!("voice-quota-failed-mint-org:{}", uuid::Uuid::new_v4()),
        user_id: "voice-quota-failed-mint-user".to_owned(),
    };
    let mut failed_mint = reserve_persistent_rate_limit(&fx.pool, &failed_scope)
        .await
        .expect("failed mint reservation");
    for _ in 1..VOICE_REQUESTS_PER_MINUTE {
        let mut reservation = reserve_persistent_rate_limit(&fx.pool, &failed_scope)
            .await
            .expect("capacity alongside pending mint");
        reservation.commit().await?;
    }
    assert!(matches!(
        reserve_persistent_rate_limit(&fx.pool, &failed_scope).await,
        Err(PersistentReserveError::Limited(_))
    ));
    failed_mint.release().await?;
    let mut successful_retry = reserve_persistent_rate_limit(&fx.pool, &failed_scope)
        .await
        .expect("failed mint releases quota");
    successful_retry.commit().await?;
    assert!(matches!(
        reserve_persistent_rate_limit(&fx.pool, &failed_scope).await,
        Err(PersistentReserveError::Limited(_))
    ));
    Ok(())
}

#[tokio::test]
async fn mounted_voice_setting_write_persists_selection_after_startup_migration() -> TestResult {
    let fx = fixture().await?;
    sqlx::raw_sql(VOICE_FIXTURES).execute(&fx.pool).await?;
    sqlx::query("DROP TABLE public.voice_settings")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_live_mint_quota_slots")
        .execute(&fx.pool)
        .await?;
    sqlx::query("DROP TABLE IF EXISTS public.voice_live_mint_quota")
        .execute(&fx.pool)
        .await?;
    crate::units::factory_web_voice::ensure_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;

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

    let (status, reread) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK, "{reread}");
    assert_eq!(reread["selected"], saved["selected"]);

    let settings_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.voice_settings') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    let quota_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.voice_live_mint_quota') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    let slots_exist: bool =
        sqlx::query_scalar("SELECT to_regclass('public.voice_live_mint_quota_slots') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(settings_exists);
    assert!(quota_exists);
    assert!(slots_exist);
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
