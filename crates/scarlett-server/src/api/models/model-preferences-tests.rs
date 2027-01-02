use super::*;
use axum::{body::Body, http::Request};
use replay_db_rs::{ReplayDb, ToolPaths};
use tower::ServiceExt as _;

#[test]
fn missing_table_classification_is_limited_to_postgres_undefined_table() {
    assert!(is_missing_preferences_table_code(Some("42P01")));
    assert!(!is_missing_preferences_table_code(None));
    assert!(!is_missing_preferences_table_code(Some("42P02")));
    assert!(!is_missing_preferences_table_code(Some("08006")));
}

#[tokio::test]
async fn startup_migration_creates_preference_storage()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;

    crate::units::model_preferences::ensure_schema(&pool).await?;

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        table_exists,
        "startup migration must create preferences storage"
    );
    Ok(())
}

#[tokio::test]
async fn startup_migration_upgrades_preferences_without_losing_existing_data()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;
    sqlx::query(
        "CREATE TABLE user_default_models (id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, model_id text NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "CREATE UNIQUE INDEX user_default_models_org_user_key ON user_default_models (org_id, user_id)",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO user_default_models (id, org_id, user_id, model_id, updated_at) VALUES (gen_random_uuid(), 'local', 'local', 'legacy-provider/model', now())",
    )
    .execute(&pool)
    .await?;

    crate::units::model_preferences::ensure_schema(&pool).await?;
    crate::units::model_preferences::ensure_schema(&pool).await?;

    let row: (String, Option<String>, Option<serde_json::Value>, Option<String>) =
        sqlx::query_as(
            "SELECT model_id, thinking_level, model_packs, default_model_pack_id FROM user_default_models WHERE org_id = 'local' AND user_id = 'local'",
        )
        .fetch_one(&pool)
        .await?;
    assert_eq!(row.0, "legacy-provider/model");
    assert_eq!(row.1, None);
    assert_eq!(row.2, None);
    assert_eq!(row.3, None);
    Ok(())
}

#[tokio::test]
async fn cold_preference_reads_stay_offline_and_requests_do_not_run_ddl()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;
    let router = crate::units::test_app(storage);

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(body["modelId"], Value::Null);
    assert_eq!(body["modelPacks"], json!([]));

    let request = Request::builder().extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"modelPacks":[{"id":"cold-pack","name":"Cold Pack","models":[{"modelId":"fixture-provider/model","thinkingLevel":"high"}]}],"defaultModelPackId":"cold-pack"}"#,
        ))?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        !table_exists,
        "a request must not create preference storage"
    );
    Ok(())
}

#[tokio::test]
async fn rejected_cold_preference_writes_do_not_create_storage()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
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
            .extension(crate::connection_metadata::loopback())
            .method(Method::PUT)
            .uri(path)
            .header("origin", "http://localhost")
            .header(HOST, "localhost")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        !table_exists,
        "rejected writes must not create preference storage"
    );
    Ok(())
}

#[tokio::test]
async fn cold_personal_model_reader_returns_empty_defaults_without_creating_storage()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;

    let defaults = crate::units::personal_models::get(&pool, "local", "cold-user").await?;
    assert_eq!(defaults.model_id, None);
    assert_eq!(defaults.thinking, None);
    assert_eq!(defaults.packs.packs, json!([]));
    assert_eq!(defaults.packs.default_id, Value::Null);

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        !table_exists,
        "personal defaults lookup must remain read-only"
    );
    Ok(())
}

#[tokio::test]
async fn cold_default_model_read_returns_empty_defaults_without_creating_table()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("DROP TABLE IF EXISTS user_default_models")
        .execute(&pool)
        .await?;
    let router = crate::units::test_app(storage);

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(
        body,
        json!({
            "modelId":null,
            "thinkingLevel":null,
            "modelPacks":[],
            "defaultModelPackId":null
        })
    );

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        !table_exists,
        "a read must not create its preferences table"
    );

    crate::units::model_preferences::ensure_schema(&pool).await?;
    sqlx::query("INSERT INTO user_default_models (id, org_id, user_id, model_id, updated_at) VALUES (gen_random_uuid(), 'local', 'local', 'preserved-provider/model', now())")
        .execute(&pool)
        .await?;
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelId":"fixture-provider/model"}"#))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let written: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(written["modelId"], "fixture-provider/model");

    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.user_default_models') IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert!(
        table_exists,
        "startup migration must initialize its storage"
    );

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let readback: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(readback["modelId"], "fixture-provider/model");
    assert_eq!(readback["thinkingLevel"], "medium");

    let request = Request::builder().extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"modelPacks":[{"id":"cold-pack","name":"Cold Pack","models":[{"modelId":"fixture-provider/pack-model","thinkingLevel":"high"}]}],"defaultModelPackId":"cold-pack"}"#,
        ))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let written: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(written["modelId"], "fixture-provider/pack-model");
    assert_eq!(written["defaultModelPackId"], "cold-pack");

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let readback: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(readback["modelPacks"][0]["id"], "cold-pack");
    assert_eq!(
        readback["modelPacks"][0]["models"][0]["modelId"],
        "fixture-provider/pack-model"
    );

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri("/web/config/model-packs")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelPacks":[],"defaultModelPackId":null}"#))?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let cleared: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(cleared["modelId"], Value::Null);
    assert_eq!(cleared["modelPacks"], json!([]));
    assert_eq!(cleared["defaultModelPackId"], Value::Null);

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .body(Body::empty())?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let after_clear: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(after_clear["modelId"], Value::Null);
    assert_eq!(after_clear["modelPacks"], json!([]));
    assert_eq!(after_clear["defaultModelPackId"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn choosing_a_default_model_keeps_saved_packs_that_have_no_default_id()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::model_preferences::ensure_schema(&pool).await?;
    let saved = json!([{"id":"fast","name":"Fast","models":[{"modelId":"openai/a","thinkingLevel":"low"}]}]);
    sqlx::query(
        "INSERT INTO user_default_models (id, org_id, user_id, model_id, thinking_level, model_packs, default_model_pack_id, updated_at) VALUES (gen_random_uuid(), 'local', 'local', 'openai/a', 'low', $1, NULL, now())",
    )
    .bind(&saved)
    .execute(&pool)
    .await?;

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelId":"openai/b"}"#))?;
    let response = crate::units::test_app(storage).oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);

    let (packs, default_id): (Value, String) = sqlx::query_as(
        "SELECT model_packs, default_model_pack_id FROM user_default_models WHERE org_id = 'local' AND user_id = 'local'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(packs[0], saved[0], "{packs}");
    assert_eq!(default_id, "default");
    assert_eq!(packs[1]["models"][0]["modelId"], "openai/b", "{packs}");
    Ok(())
}

#[tokio::test]
async fn choosing_a_default_model_saves_that_model_when_the_default_pack_is_not_first()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::model_preferences::ensure_schema(&pool).await?;
    let saved = json!([
        {"id":"other","name":"Other","models":[{"modelId":"openai/first","thinkingLevel":"low"}]},
        {"id":"main","name":"Main","models":[{"modelId":"openai/a","thinkingLevel":"high"}]}
    ]);
    sqlx::query(
        "INSERT INTO user_default_models (id, org_id, user_id, model_id, thinking_level, model_packs, default_model_pack_id, updated_at) VALUES (gen_random_uuid(), 'local', 'local', 'openai/a', 'high', $1, 'main', now())",
    )
    .bind(&saved)
    .execute(&pool)
    .await?;

    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::PUT)
        .uri("/web/config/default-model")
        .header("origin", "http://localhost")
        .header(HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"modelId":"openai/b"}"#))?;
    let response = crate::units::test_app(storage).oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), BODY_LIMIT).await?)?;
    assert_eq!(body["modelId"], "openai/b");

    let (model_id, level): (String, String) = sqlx::query_as(
        "SELECT model_id, thinking_level FROM user_default_models WHERE org_id = 'local' AND user_id = 'local'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((model_id.as_str(), level.as_str()), ("openai/b", "high"));
    Ok(())
}
