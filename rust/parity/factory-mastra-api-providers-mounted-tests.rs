use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
    routing::any,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{ProviderRegistryConfig, handle};

async fn get(router: &Router, path: &str) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())
        .expect("valid fixture request");
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("mounted provider route responds");
    let status = response.status();
    let body = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("bounded provider response");
    (status, serde_json::from_slice(&body).expect("JSON provider response"))
}

#[tokio::test]
async fn mounted_provider_registry_lists_only_enabled_providers() {
    let fixture_path = std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tools/fixtures/provider-registry.json"
    ));
    let mut fixture: Value = serde_json::from_str(
        &tokio::fs::read_to_string(fixture_path)
            .await
            .expect("read provider fixture"),
    )
    .expect("parse provider fixture");

    fixture["toolProviders"]["sample-tools"]["enabled"] = json!(true);
    let mut disabled_tool = fixture["toolProviders"]["sample-tools"].clone();
    disabled_tool["info"]["id"] = json!("disabled-tools");
    disabled_tool["enabled"] = json!(false);
    fixture["toolProviders"]["disabled-tools"] = disabled_tool;

    fixture["processorProviders"]["sample-processor"]["enabled"] = json!(true);
    let mut disabled_processor = fixture["processorProviders"]["sample-processor"].clone();
    disabled_processor["info"]["id"] = json!("disabled-processor");
    disabled_processor["enabled"] = json!(false);
    fixture["processorProviders"]["disabled-processor"] = disabled_processor;

    let directory = tempfile::tempdir().expect("create isolated provider fixture directory");
    let registry_path = directory.path().join("provider-registry.json");
    tokio::fs::write(
        &registry_path,
        serde_json::to_vec(&fixture).expect("serialize provider fixture"),
    )
    .await
    .expect("write isolated provider fixture");

    let mounted = Router::new()
        .route("/api/tool-providers", any(handle))
        .route("/api/tool-providers/{*rest}", any(handle))
        .route("/api/processor-providers", any(handle))
        .route("/api/processor-providers/{*rest}", any(handle));
    let (status, body) = get(&mounted, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Editor is not configured"}));

    let router = mounted.layer(Extension(ProviderRegistryConfig::new(Some(registry_path))));
    let (status, body) = get(&router, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["providers"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["providers"][0]["id"], "sample-tools");

    let (status, body) = get(&router, "/api/tool-providers/disabled-tools/health").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Provider not found"}));

    let (status, body) = get(&router, "/api/tool-providers/sample-tools/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true}));

    let (status, body) = get(&router, "/api/processor-providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["providers"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["providers"][0]["id"], "sample-processor");

    let (status, body) = get(&router, "/api/processor-providers/disabled-processor").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Provider not found"}));
}
