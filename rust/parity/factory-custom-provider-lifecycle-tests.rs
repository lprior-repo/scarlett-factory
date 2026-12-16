use super::*;
use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;
use axum::{
    Router,
    body::Body,
    http::{Method, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use std::{error::Error, sync::Arc};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

const PROVIDERS: &str = "/web/config/custom-providers";
const URL: &str = "https://fixture.example.invalid/v1";
const KEY: &str = "offline-lifecycle-synthetic-key";

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    expected: StatusCode,
) -> Result<Value, Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    assert!(
        !String::from_utf8_lossy(&bytes).contains(KEY),
        "provider settings exposed the API key"
    );
    assert_eq!(
        status,
        expected,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn mounted_provider_rename_preserves_secret_and_delete_respects_scope()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let custom_providers = Arc::new(crate::units::CustomProviders::new(
        storage.pool.clone(),
        storage.sandbox_env_key.clone(),
        false,
    ));
    let (_stop, shutdown) = watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
    .layer(axum::Extension(Arc::clone(&custom_providers)));
    let empty = request(&router, Method::GET, PROVIDERS, None, StatusCode::OK).await?;
    assert_eq!(empty["providers"], json!([]));

    let created = request(&router, Method::POST, PROVIDERS, Some(json!({"name":"QA Fixture Original", "url":URL, "apiKey":KEY, "check":false, "models":["alpha"]})), StatusCode::OK).await?;
    assert_eq!(created["provider"]["id"], "qa-fixture-original");
    assert_eq!(created["provider"]["scope"], "user");
    assert_eq!(created["provider"]["hasApiKey"], true);
    let updated = request(&router, Method::POST, PROVIDERS, Some(json!({"name":"QA Fixture Updated", "previousId":"qa-fixture-original", "url":URL, "check":false, "models":["beta"]})), StatusCode::OK).await?;
    assert_eq!(updated["provider"]["id"], "qa-fixture-updated");
    assert_eq!(updated["provider"]["hasApiKey"], true);
    assert_eq!(updated["provider"]["models"], json!(["beta"]));
    let listed = request(&router, Method::GET, PROVIDERS, None, StatusCode::OK).await?;
    assert_eq!(listed["providers"], json!([updated["provider"]]));

    let path = format!("{PROVIDERS}/qa-fixture-updated");
    let wrong_scope = request(
        &router,
        Method::DELETE,
        &format!("{path}?scope=org"),
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(wrong_scope["error"], "custom_provider_not_found");
    let listed = request(&router, Method::GET, PROVIDERS, None, StatusCode::OK).await?;
    assert_eq!(listed["providers"], json!([updated["provider"]]));
    let deleted = request(
        &router,
        Method::DELETE,
        &format!("{path}?scope=user"),
        None,
        StatusCode::OK,
    )
    .await?;
    assert_eq!(deleted, json!({"ok":true}));
    let repeated = request(
        &router,
        Method::DELETE,
        &format!("{path}?scope=user"),
        None,
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(repeated["error"], "custom_provider_not_found");
    let listed = request(&router, Method::GET, PROVIDERS, None, StatusCode::OK).await?;
    assert_eq!(listed["providers"], json!([]));
    custom_providers.drain().await?;
    Ok(())
}
