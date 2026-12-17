use std::sync::Arc;

use axum::{Router, body::{Body, to_bytes}, http::{Method, StatusCode}};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use super::ProviderRegistryConfig;
use super::super::{
    DispatchRuntime, Original, factory_mastra_api_agent_controller::test_support::storage_at,
    factory_pg_collection::ensure_collection, factory_router::router_with_provider_registry,
};

fn mounted(url: &str, config: ProviderRegistryConfig) -> Router {
    let storage = storage_at(url);
    let runtime = DispatchRuntime::new(storage.pool.clone(), watch::channel(false).1);
    router_with_provider_registry(storage, Arc::default(), Arc::new(Notify::new()), Original::Disabled, runtime, config)
}

async fn get(router: &Router, path: &str) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .method(Method::GET)
        .uri(path)
        .header("host", "localhost")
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

    let db = ReplayDb::start(ToolPaths::from_path().expect("find PostgreSQL tooling"))
        .await.expect("start isolated PostgreSQL");
    let url = db.url();
    let unconfigured = mounted(&url, ProviderRegistryConfig::default());
    let (status, body) = get(&unconfigured, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Editor is not configured"}));

    let router = mounted(&url, ProviderRegistryConfig::new(Some(registry_path)));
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

#[tokio::test]
async fn mounted_disconnect_deletes_only_the_callers_own_connection_row() {
    let db = ReplayDb::start(ToolPaths::from_path().expect("find PostgreSQL tooling"))
        .await
        .expect("start isolated PostgreSQL");
    let url = db.url();
    let storage = storage_at(&url);
    ensure_collection(&storage.pool, &crate::mastra_schemas::MASTRA_TOOL_PROVIDER_CONNECTIONS)
        .await
        .expect("create native connection collection");
    sqlx::query(
        "INSERT INTO mastra_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'disconnect-fixture', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('peer-author', 'disconnect-fixture', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('local', 'disconnect-fixture-other', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('local', 'disconnect-fixture', 'conn-other', 'disconnect-toolkit', 'shared', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .expect("seed disconnect fixture rows");
    let router = mounted(&url, ProviderRegistryConfig::default());
    let disconnect = |uri: &'static str| {
        let router = router.clone();
        async move {
            router
                .oneshot(
                    axum::http::Request::builder()
                        .method(Method::DELETE)
                        .uri(uri)
                        .header("host", "localhost")
                        .body(Body::empty())
                        .expect("valid disconnect request"),
                )
                .await
                .expect("mounted disconnect route responds")
        }
    };
    let wrong_toolkit = disconnect("/api/tool-providers/disconnect-fixture/connections/conn-owned?toolkit=other").await;
    assert_eq!(wrong_toolkit.status(), StatusCode::FORBIDDEN);
    let response = disconnect("/api/tool-providers/disconnect-fixture/connections/conn-owned?toolkit=disconnect-toolkit").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("bounded disconnect response");
    let body: Value = serde_json::from_slice(&body).expect("JSON disconnect response");
    assert_eq!(body, json!({"ok": true, "revoked": false}));

    let remaining: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT \"authorId\", \"providerId\", \"connectionId\" \
         FROM mastra_tool_provider_connections \
         WHERE \"providerId\" IN ('disconnect-fixture', 'disconnect-fixture-other') \
         ORDER BY \"authorId\", \"providerId\", \"connectionId\"",
    )
    .fetch_all(&storage.pool)
    .await
    .expect("read remaining disconnect fixture rows");
    assert_eq!(
        remaining,
        vec![
            (
                "local".to_owned(),
                "disconnect-fixture".to_owned(),
                "conn-other".to_owned()
            ),
            (
                "local".to_owned(),
                "disconnect-fixture-other".to_owned(),
                "conn-owned".to_owned()
            ),
            (
                "peer-author".to_owned(),
                "disconnect-fixture".to_owned(),
                "conn-owned".to_owned()
            ),
        ]
    );

    let missing = disconnect("/api/tool-providers/disconnect-fixture/connections/conn-missing").await;
    assert_eq!(missing.status(), StatusCode::FORBIDDEN);
    let body = to_bytes(missing.into_body(), 1_048_576)
        .await
        .expect("bounded disconnect response");
    let body: Value = serde_json::from_slice(&body).expect("JSON disconnect response");
    assert_eq!(
        body,
        json!({"error": "You do not have permission to disconnect this connection"})
    );
}

#[tokio::test]
async fn mounted_disconnect_deletes_only_the_callers_own_connection_row() {
    let db = ReplayDb::start(ToolPaths::from_path().expect("find PostgreSQL tooling"))
        .await
        .expect("start isolated PostgreSQL");
    let url = db.url();
    let storage = storage_at(&url);
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS mastra_tool_provider_connections (\
         \"authorId\" TEXT NOT NULL, \
         \"providerId\" TEXT NOT NULL, \
         \"connectionId\" TEXT NOT NULL, \
         toolkit TEXT, \
         label TEXT, \
         scope TEXT, \
         \"createdAt\" TIMESTAMP NOT NULL, \
         \"updatedAt\" TIMESTAMP NOT NULL, \
         \"createdAtZ\" TIMESTAMPTZ DEFAULT now(), \
         \"updatedAtZ\" TIMESTAMPTZ DEFAULT now(), \
         PRIMARY KEY (\"authorId\", \"providerId\", \"connectionId\"))",
    )
    .execute(&storage.pool)
    .await
    .expect("create disconnect fixture table");
    sqlx::query(
        "INSERT INTO mastra_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'disconnect-fixture', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('peer-author', 'disconnect-fixture', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('local', 'disconnect-fixture-other', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('local', 'disconnect-fixture', 'conn-other', 'disconnect-toolkit', 'shared', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .expect("seed disconnect fixture rows");
    let router = mounted(&url, ProviderRegistryConfig::default());
    let disconnect = |uri: &'static str| {
        let router = router.clone();
        async move {
            router
                .oneshot(
                    axum::http::Request::builder()
                        .method(Method::DELETE)
                        .uri(uri)
                        .header("host", "localhost")
                        .body(Body::empty())
                        .expect("valid disconnect request"),
                )
                .await
                .expect("mounted disconnect route responds")
        }
    };
    let response = disconnect("/api/tool-providers/disconnect-fixture/connections/conn-owned").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("bounded disconnect response");
    let body: Value = serde_json::from_slice(&body).expect("JSON disconnect response");
    assert_eq!(body, json!({"ok": true, "revoked": false}));

    let remaining: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT \"authorId\", \"providerId\", \"connectionId\" \
         FROM mastra_tool_provider_connections \
         WHERE \"providerId\" IN ('disconnect-fixture', 'disconnect-fixture-other') \
         ORDER BY \"authorId\", \"providerId\", \"connectionId\"",
    )
    .fetch_all(&storage.pool)
    .await
    .expect("read remaining disconnect fixture rows");
    assert_eq!(
        remaining,
        vec![
            (
                "local".to_owned(),
                "disconnect-fixture".to_owned(),
                "conn-other".to_owned()
            ),
            (
                "local".to_owned(),
                "disconnect-fixture-other".to_owned(),
                "conn-owned".to_owned()
            ),
            (
                "peer-author".to_owned(),
                "disconnect-fixture".to_owned(),
                "conn-owned".to_owned()
            ),
        ]
    );

    let missing = disconnect("/api/tool-providers/disconnect-fixture/connections/conn-missing").await;
    assert_eq!(missing.status(), StatusCode::FORBIDDEN);
    let body = to_bytes(missing.into_body(), 1_048_576)
        .await
        .expect("bounded disconnect response");
    let body: Value = serde_json::from_slice(&body).expect("JSON disconnect response");
    assert_eq!(
        body,
        json!({"error": "You do not have permission to disconnect this connection"})
    );
}
