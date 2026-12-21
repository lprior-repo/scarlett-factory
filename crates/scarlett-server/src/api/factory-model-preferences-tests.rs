use super::*;
use axum::{body::Body, http::Request};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::error::Error;
use tower::ServiceExt as _;

#[test]
fn missing_table_classification_is_limited_to_postgres_undefined_table() {
    assert!(is_missing_preferences_table_code(Some("42P01")));
    assert!(!is_missing_preferences_table_code(None));
    assert!(!is_missing_preferences_table_code(Some("42P02")));
    assert!(!is_missing_preferences_table_code(Some("08006")));
}

#[tokio::test]
async fn cold_model_packs_write_initializes_storage_and_can_be_cleared()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;
    let router = crate::units::test_app(storage);

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.user_default_models') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!table_exists, "fixture must begin without model preferences");

    let request = Request::builder()
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"modelPacks":[{"id":"cold-pack","name":"Cold Pack","models":[{"modelId":"fixture-provider/pack-model","thinkingLevel":"high"}]}],"defaultModelPackId":"cold-pack"}"#,
        ))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let written: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(written["modelId"], "fixture-provider/pack-model");
    assert_eq!(written["defaultModelPackId"], "cold-pack");

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let readback: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(readback["modelPacks"][0]["id"], "cold-pack");
    assert_eq!(
        readback["modelPacks"][0]["models"][0]["modelId"],
        "fixture-provider/pack-model"
    );

    let request = Request::builder()
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelPacks":[],"defaultModelPackId":null}"#))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let cleared: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(cleared["modelId"], Value::Null);
    assert_eq!(cleared["modelPacks"], json!([]));
    assert_eq!(cleared["defaultModelPackId"], Value::Null);

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let after_clear: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(after_clear["modelId"], Value::Null);
    assert_eq!(after_clear["modelPacks"], json!([]));
    assert_eq!(after_clear["defaultModelPackId"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn rejected_cold_preference_writes_do_not_create_storage()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;
    let router = crate::units::test_app(storage);

    for (path, body) in [
        ("/web/config/default-model", "not json"),
        (
            "/web/config/default-model",
            r#"{"modelId":"no-provider-separator"}"#,
        ),
        (
            "/web/config/model-packs",
            r#"{"modelPacks":[{"id":"bad","name":"Bad","models":[]}],"defaultModelPackId":"bad"}"#,
        ),
    ] {
        let request = Request::builder()
            .method(Method::PUT)
            .uri(path)
            .header(HOST, "localhost")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.user_default_models') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!table_exists, "rejected writes must not create preference storage");
    Ok(())
}

#[tokio::test]
async fn cold_personal_model_reader_returns_empty_defaults_without_creating_storage()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;

    let defaults = crate::units::factory_personal_models::get(&pool, "local", "cold-user").await?;
    assert_eq!(defaults.model_id, None);
    assert_eq!(defaults.thinking, None);
    assert_eq!(defaults.packs.packs, json!([]));
    assert_eq!(defaults.packs.default_id, Value::Null);

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.user_default_models') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!table_exists, "personal defaults lookup must remain read-only");
    Ok(())
}

#[tokio::test]
async fn cold_default_model_read_returns_empty_defaults_without_creating_table()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;
    let router = crate::units::test_app(storage);

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(
        body,
        json!({
            "modelId":null,
            "thinkingLevel":null,
            "modelPacks":[],
            "defaultModelPackId":null
        })
    );

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.user_default_models') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(!table_exists, "a read must not create its preferences table");

    let request = Request::builder()
        .method(Method::PUT)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelId":"fixture-provider/model"}"#))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let written: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(written["modelId"], "fixture-provider/model");

    let table_exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.user_default_models') IS NOT NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert!(table_exists, "the first write must initialize its storage");

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let readback: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(readback["modelId"], "fixture-provider/model");
    assert_eq!(readback["thinkingLevel"], "medium");

    let request = Request::builder()
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"modelPacks":[{"id":"cold-pack","name":"Cold Pack","models":[{"modelId":"fixture-provider/pack-model","thinkingLevel":"high"}]}],"defaultModelPackId":"cold-pack"}"#,
        ))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let written: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(written["modelId"], "fixture-provider/pack-model");
    assert_eq!(written["defaultModelPackId"], "cold-pack");

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let readback: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(readback["modelPacks"][0]["id"], "cold-pack");
    assert_eq!(
        readback["modelPacks"][0]["models"][0]["modelId"],
        "fixture-provider/pack-model"
    );

    let request = Request::builder()
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelPacks":[],"defaultModelPackId":null}"#))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let cleared: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(cleared["modelId"], Value::Null);
    assert_eq!(cleared["modelPacks"], json!([]));
    assert_eq!(cleared["defaultModelPackId"], Value::Null);

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let after_clear: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?,
    )?;
    assert_eq!(after_clear["modelId"], Value::Null);
    assert_eq!(after_clear["modelPacks"], json!([]));
    assert_eq!(after_clear["defaultModelPackId"], Value::Null);
    Ok(())
}
