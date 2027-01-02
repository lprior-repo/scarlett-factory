use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use super::super::{
    DispatchRuntime, Original, agent_controller::test_support::storage_at,
    router::router_with_provider_registry,
};
use super::ProviderRegistryConfig;

pub(super) const PROJECT_ID: &str = "00000000-0000-4000-8000-000000000001";

pub(super) async fn start_db() -> ReplayDb {
    let db = ReplayDb::start(ToolPaths::from_path().expect("find PostgreSQL tooling"))
        .await
        .expect("start isolated PostgreSQL");
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .expect("acquire schema connection"),
    )
    .await
    .expect("install public schema");
    sqlx::query(
        "INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
    )
    .bind(PROJECT_ID)
    .execute(&storage.pool)
    .await
    .expect("insert fixture project");
    db
}

fn mounted(url: &str, config: ProviderRegistryConfig) -> Router {
    let storage = storage_at(url);
    let runtime = DispatchRuntime::new(storage.pool.clone(), watch::channel(false).1);
    router_with_provider_registry(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        Original::Disabled,
        runtime,
        config,
    )
}

async fn get(router: &Router, path: &str) -> (StatusCode, Value) {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(path)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("x-scarlett-project", PROJECT_ID)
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
    (
        status,
        serde_json::from_slice(&body).expect("JSON provider response"),
    )
}

async fn send_json(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri(path)
                .header("origin", "http://localhost")
                .header("host", "localhost")
                .header("x-scarlett-project", PROJECT_ID)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::to_vec(&body).expect("serialize provider body"),
                ))
                .expect("valid provider request"),
        )
        .await
        .expect("mounted provider route responds");
    json_response(response).await
}

#[tokio::test]
async fn processor_execution_redacts_messages_and_rejects_unknown_names() {
    let db = start_db().await;
    let router = mounted(&db.url(), ProviderRegistryConfig::default());
    let body = json!({"phase":"input", "messages":[{"role":"user","content":"Email alice@example.com"}], "config":{"patterns":["alice@example\\.com"]}});
    let (status, result) = send_json(&router, Method::POST, "/api/processors/personal-data-filter/execute", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["messages"][0]["content"], "Email [REDACTED]");
    let (status, _) = send_json(&router, Method::POST, "/api/processors/unknown-processor/execute", body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn delete(router: &Router, path: &str) -> axum::response::Response {
    router
        .clone()
        .oneshot(
            axum::http::Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::DELETE)
                .uri(path)
                .header("origin", "http://localhost")
                .header("host", "localhost")
                .header("x-scarlett-project", PROJECT_ID)
                .body(Body::empty())
                .expect("valid disconnect request"),
        )
        .await
        .expect("mounted disconnect route responds")
}

async fn json_response(response: axum::response::Response) -> (StatusCode, Value) {
    let status = response.status();
    let body = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("bounded disconnect response");
    (
        status,
        serde_json::from_slice(&body).expect("JSON disconnect response"),
    )
}

async fn connection_exists(pool: &sqlx::PgPool, connection_id: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM scarlett_tool_provider_connections \
         WHERE \"providerId\" = 'disconnect-pins-fixture' AND \"connectionId\" = $1)",
    )
    .bind(connection_id)
    .fetch_one(pool)
    .await
    .expect("read disconnect fixture row")
}

async fn connection_timestamps(
    pool: &sqlx::PgPool,
    author_id: &str,
    connection_id: &str,
) -> (String, String) {
    sqlx::query_as(
        r#"SELECT to_char("updatedAt", 'YYYY-MM-DD HH24:MI:SS.US'),
                  to_char("updatedAtZ", 'YYYY-MM-DD HH24:MI:SS.US TZ')
           FROM scarlett_tool_provider_connections
           WHERE "authorId" = $1 AND "providerId" = 'sample-tools' AND "connectionId" = $2"#,
    )
    .bind(author_id)
    .bind(connection_id)
    .fetch_one(pool)
    .await
    .expect("read provider connection timestamps")
}

#[tokio::test]
async fn mounted_provider_registry_lists_only_enabled_providers() {
    let mut fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/provider-registry-test-fixture.json"
    )))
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

    let db = start_db().await;
    let url = db.url();
    let unconfigured = mounted(&url, ProviderRegistryConfig::default());
    let (status, body) = get(&unconfigured, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"providers":[]}));

    let router = mounted(&url, ProviderRegistryConfig::new(Some(registry_path)));
    let (status, body) = get(&router, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["providers"].as_array().map(Vec::len), Some(1));
    assert_eq!(body["providers"][0]["id"], "sample-tools");
    assert_eq!(
        body["providers"][0]["capabilities"],
        json!({
            "multipleConnectionsPerToolkit":false,
            "batchConnectionStatus":false,
            "reauthorizeReusesConnectionId":false
        })
    );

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

    let (status, body) = get(&router, "/api/processor-providers/sample-processor").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], "sample-processor");
    assert_eq!(body["configSchema"], fixture["processorProviders"]["sample-processor"]["configSchema"]);
    assert_eq!(body["availablePhases"], fixture["processorProviders"]["sample-processor"]["availablePhases"]);

    let (status, body) = get(&router, "/api/processor-providers/disabled-processor").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Provider not found"}));
}

#[tokio::test]
async fn mounted_tool_provider_list_unconfigured_is_empty_but_configured_but_failing_errors() {
    let db = start_db().await;
    let url = db.url();
    let unconfigured = mounted(&url, ProviderRegistryConfig::default());
    let (status, body) = get(&unconfigured, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"providers":[]}));

    let directory = tempfile::tempdir().expect("create broken provider fixture directory");
    let registry_path = directory.path().join("provider-registry.json");
    tokio::fs::write(&registry_path, "{not json")
        .await
        .expect("write broken provider fixture");
    let broken = mounted(&url, ProviderRegistryConfig::new(Some(registry_path)));
    let (status, body) = get(&broken, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Invalid provider registry"}));
}

#[tokio::test]
async fn mounted_configured_provider_status_and_updates_require_native_authorization_adapter() {
    let mut fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/provider-registry-test-fixture.json"
    )))
    .expect("parse provider fixture");
    fixture["toolProviders"]["sample-tools"]["enabled"] = json!(true);
    fixture["toolProviders"]["sample-tools"]["toolkits"]["data"] = json!([
        {"slug":"sample","name":"Sample"}
    ]);
    fixture["toolProviders"]["sample-tools"]["capabilities"] = json!({
        "multipleConnectionsPerToolkit": true,
        "batchConnectionStatus": true,
        "reauthorizeReusesConnectionId": true,
        "supportsRevoke": false
    });
    let directory = tempfile::tempdir().expect("create provider fixture directory");
    let registry_path = directory.path().join("provider-registry.json");
    tokio::fs::write(
        &registry_path,
        serde_json::to_vec(&fixture).expect("serialize provider fixture"),
    )
    .await
    .expect("write configured provider fixture");

    let db = start_db().await;
    let url = db.url();
    let storage = storage_at(&url);
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .expect("acquire schema connection"),
    )
    .await
    .expect("create native public schema");
    let router = mounted(&url, ProviderRegistryConfig::new(Some(registry_path)));
    let (status, listed) = get(&router, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed["providers"][0]["capabilities"],
        json!({
            "multipleConnectionsPerToolkit":true,
            "batchConnectionStatus":true,
            "reauthorizeReusesConnectionId":true,
            "supportsRevoke":false
        })
    );
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, label, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'sample-tools', 'status-local', 'sample', 'Current', 'per-author', now(), now()), \
                ('another-user', 'sample-tools', 'status-private', 'sample', 'Private', 'per-author', now(), now()), \
                ('shared', 'sample-tools', 'status-shared', 'sample', 'Shared', 'shared', now(), now()), \
                ('other-shared-owner', 'sample-tools', 'status-spoof-shared', 'sample', 'Invalid', 'shared', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .expect("seed provider connections");
    sqlx::query("UPDATE scarlett_tool_provider_connections SET org_id = 'local', project_id = $1::uuid WHERE \"providerId\" = 'sample-tools'")
        .bind(PROJECT_ID).execute(&storage.pool).await.expect("scope provider connections");

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[
            {"connectionId":"status-local","toolkit":"sample"},
            {"connectionId":"status-private","toolkit":"sample"},
            {"connectionId":"status-shared","toolkit":"sample"},
            {"connectionId":"status-spoof-shared","toolkit":"sample"},
            {"connectionId":"status-wrong-toolkit","toolkit":"sample"},
            {"connectionId":"status-local","toolkit":"sample"},
            {"connectionId":"status-unknown","toolkit":"sample"}
        ]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"items":{
            "status-local":{"connected":true},
            "status-private":{"connected":false},
            "status-shared":{"connected":true},
            "status-spoof-shared":{"connected":false},
            "status-wrong-toolkit":{"connected":false},
            "status-unknown":{"connected":false}
        }})
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/authorize",
        json!({"toolkit":"sample","connectionId":"status-local","label":"Unapplied"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(
        body,
        json!({"error":"Tool provider sample-tools has no native authorization adapter configured"})
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_tool_provider_connections WHERE \"providerId\" = 'sample-tools'",
    )
    .fetch_one(&storage.pool)
    .await
    .expect("verify unsupported authorization had no storage side effect");
    assert_eq!(count, 4);
    let label: Option<String> = sqlx::query_scalar(
        "SELECT label FROM scarlett_tool_provider_connections \
         WHERE \"authorId\" = 'local' AND \"providerId\" = 'sample-tools' \
           AND \"connectionId\" = 'status-local'",
    )
    .fetch_one(&storage.pool)
    .await
    .expect("verify unsupported reauthorization did not relabel connection");
    assert_eq!(label.as_deref(), Some("Current"));

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/authorize",
        json!({"toolkit":"not-registered"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Tool provider sample-tools does not support toolkit not-registered"})
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/authorize",
        json!({"toolkit":"sample","scope":"caller-supplied"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Cannot authorize caller-supplied connection: request context has no resourceId"})
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/missing-provider/authorize",
        json!({"toolkit":"sample"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"error":"Provider not found"}));

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"items":{}}));

    fixture["toolProviders"]["sample-tools"]["capabilities"]["batchConnectionStatus"] =
        json!(false);
    tokio::fs::write(
        directory.path().join("provider-registry.json"),
        serde_json::to_vec(&fixture).expect("serialize provider fixture"),
    )
    .await
    .expect("disable registered batch status capability");
    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Tool provider sample-tools does not support getConnectionStatus"})
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[{"connectionId":"status-local","toolkit":"sample"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Tool provider sample-tools does not support getConnectionStatus"})
    );

    sqlx::query(
        r#"UPDATE scarlett_tool_provider_connections
           SET "updatedAt" = TIMESTAMP '2020-01-02 03:04:05.000006',
               "updatedAtZ" = TIMESTAMPTZ '2020-01-02 03:04:05.000006+00'
           WHERE "authorId" = 'local' AND "providerId" = 'sample-tools'
             AND "connectionId" = 'status-local'"#,
    )
    .execute(&storage.pool)
    .await
    .expect("set stable initial connection timestamps");
    let initial_timestamps = connection_timestamps(&storage.pool, "local", "status-local").await;
    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":"Renamed"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"ok":true,"label":"Renamed"}));
    let stored_label: Option<String> = sqlx::query_scalar(
        "SELECT label FROM scarlett_tool_provider_connections \
         WHERE \"authorId\" = 'local' AND \"providerId\" = 'sample-tools' \
           AND \"connectionId\" = 'status-local'",
    )
    .fetch_one(&storage.pool)
    .await
    .expect("read renamed connection label");
    assert_eq!(stored_label.as_deref(), Some("Renamed"));
    let renamed_timestamps = connection_timestamps(&storage.pool, "local", "status-local").await;
    assert_ne!(renamed_timestamps.0, initial_timestamps.0);
    assert_ne!(renamed_timestamps.1, initial_timestamps.1);

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":" Renamed "}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":"Renamed"}));
    assert_eq!(
        connection_timestamps(&storage.pool, "local", "status-local").await,
        renamed_timestamps
    );
    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":null}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":null}));
    let null_cleared_label: Option<String> = sqlx::query_scalar(
        "SELECT label FROM scarlett_tool_provider_connections \
         WHERE \"authorId\" = 'local' AND \"providerId\" = 'sample-tools' \
           AND \"connectionId\" = 'status-local'",
    )
    .fetch_one(&storage.pool)
    .await
    .expect("read explicitly cleared connection label");
    assert_eq!(null_cleared_label, None);
    let null_cleared_timestamps =
        connection_timestamps(&storage.pool, "local", "status-local").await;
    assert_ne!(null_cleared_timestamps.0, renamed_timestamps.0);
    assert_ne!(null_cleared_timestamps.1, renamed_timestamps.1);

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":null}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":null}));
    assert_eq!(
        connection_timestamps(&storage.pool, "local", "status-local").await,
        null_cleared_timestamps
    );

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":"Renamed"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":"Renamed"}));
    let relabeled_timestamps = connection_timestamps(&storage.pool, "local", "status-local").await;
    assert_ne!(relabeled_timestamps.0, null_cleared_timestamps.0);
    assert_ne!(relabeled_timestamps.1, null_cleared_timestamps.1);

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":""}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":null}));
    let cleared_label: Option<String> = sqlx::query_scalar(
        "SELECT label FROM scarlett_tool_provider_connections \
         WHERE \"authorId\" = 'local' AND \"providerId\" = 'sample-tools' \
           AND \"connectionId\" = 'status-local'",
    )
    .fetch_one(&storage.pool)
    .await
    .expect("read cleared connection label");
    assert_eq!(cleared_label, None);
    let cleared_timestamps = connection_timestamps(&storage.pool, "local", "status-local").await;
    assert_ne!(cleared_timestamps.0, relabeled_timestamps.0);
    assert_ne!(cleared_timestamps.1, relabeled_timestamps.1);

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":""}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":null}));
    assert_eq!(
        connection_timestamps(&storage.pool, "local", "status-local").await,
        cleared_timestamps
    );

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-local",
        json!({"label":null}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true,"label":null}));
    assert_eq!(
        connection_timestamps(&storage.pool, "local", "status-local").await,
        cleared_timestamps
    );

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-shared",
        json!({"label":" Shared rename "}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"ok":true,"label":"Shared rename"}));
    let shared_label: Option<String> = sqlx::query_scalar(
        "SELECT label FROM scarlett_tool_provider_connections \
         WHERE \"authorId\" = 'shared' AND \"providerId\" = 'sample-tools' \
           AND \"connectionId\" = 'status-shared'",
    )
    .fetch_one(&storage.pool)
    .await
    .expect("read renamed shared connection label");
    assert_eq!(shared_label.as_deref(), Some("Shared rename"));

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-private",
        json!({"label":"Other"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error":"You do not have permission to update this connection"})
    );

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-spoof-shared",
        json!({"label":"Wrong owner"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error":"You do not have permission to update this connection"})
    );

    let (status, body) = send_json(
        &router,
        Method::PATCH,
        "/api/tool-providers/sample-tools/connections/status-missing",
        json!({"label":null}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"Connection status-missing not found for provider sample-tools"})
    );
}

#[tokio::test]
async fn mounted_authorize_rejects_unknown_top_level_keys_before_dispatch() {
    let mut fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/provider-registry-test-fixture.json"
    )))
    .expect("parse provider fixture");
    fixture["toolProviders"]["sample-tools"]["enabled"] = json!(true);
    fixture["toolProviders"]["sample-tools"]["toolkits"]["data"] = json!([
        {"slug":"sample","name":"Sample"}
    ]);
    let directory = tempfile::tempdir().expect("create provider fixture directory");
    let registry_path = directory.path().join("provider-registry.json");
    tokio::fs::write(
        &registry_path,
        serde_json::to_vec(&fixture).expect("serialize provider fixture"),
    )
    .await
    .expect("write configured provider fixture");

    let db = start_db().await;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(registry_path)));

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/authorize",
        json!({"toolkit":"sample","ignored":"value"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"ignored","message":"Unrecognized key"}]
        })
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/authorize",
        json!({"toolkit":"sample"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
    assert_eq!(
        body,
        json!({"error":"Tool provider sample-tools has no native authorization adapter configured"})
    );
}

#[tokio::test]
async fn mounted_connection_status_rejects_unknown_top_level_and_nested_item_keys() {
    let mut fixture: Value = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/provider-registry-test-fixture.json"
    )))
    .expect("parse provider fixture");
    fixture["toolProviders"]["sample-tools"]["enabled"] = json!(true);
    fixture["toolProviders"]["sample-tools"]["capabilities"] = json!({
        "multipleConnectionsPerToolkit": true,
        "batchConnectionStatus": true,
        "reauthorizeReusesConnectionId": true,
        "supportsRevoke": false
    });
    let directory = tempfile::tempdir().expect("create provider fixture directory");
    let registry_path = directory.path().join("provider-registry.json");
    tokio::fs::write(
        &registry_path,
        serde_json::to_vec(&fixture).expect("serialize provider fixture"),
    )
    .await
    .expect("write configured provider fixture");

    let db = start_db().await;
    let url = db.url();
    let storage = storage_at(&url);
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .expect("acquire schema connection"),
    )
    .await
    .expect("create native public schema");
    let router = mounted(&url, ProviderRegistryConfig::new(Some(registry_path)));

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[],"extra":true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"extra","message":"Unrecognized key"}]
        })
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[{
            "connectionId":"status-local",
            "toolkit":"sample",
            "note":"ignored"
        }]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"items.0.note","message":"Unrecognized key"}]
        })
    );

    let (status, body) = send_json(
        &router,
        Method::POST,
        "/api/tool-providers/sample-tools/connection-status",
        json!({"items":[{"connectionId":"status-local","toolkit":"sample"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"items":{"status-local":{"connected":false}}}));
}

#[tokio::test]
async fn mounted_disconnect_deletes_only_the_callers_own_connection_row() {
    let db = start_db().await;
    let url = db.url();
    let storage = storage_at(&url);
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .expect("acquire schema connection"),
    )
    .await
    .expect("create native public schema");
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'disconnect-fixture', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('peer-author', 'disconnect-fixture', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('local', 'disconnect-fixture-other', 'conn-owned', 'disconnect-toolkit', 'per-author', now(), now()), \
                ('local', 'disconnect-fixture', 'conn-other', 'disconnect-toolkit', 'shared', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .expect("seed disconnect fixture rows");
    sqlx::query("UPDATE scarlett_tool_provider_connections SET org_id = 'local', project_id = $1::uuid WHERE \"providerId\" LIKE 'disconnect-fixture%'")
        .bind(PROJECT_ID).execute(&storage.pool).await.expect("scope disconnect connections");
    let router = mounted(&url, ProviderRegistryConfig::default());
    let disconnect = |uri: &'static str| {
        let router = router.clone();
        async move {
            router
                .oneshot(
                    axum::http::Request::builder()
                        .extension(crate::connection_metadata::loopback())
                        .method(Method::DELETE)
                        .uri(uri)
                        .header("origin", "http://localhost")
                        .header("host", "localhost")
                        .header("x-scarlett-project", PROJECT_ID)
                        .body(Body::empty())
                        .expect("valid disconnect request"),
                )
                .await
                .expect("mounted disconnect route responds")
        }
    };
    let wrong_toolkit =
        disconnect("/api/tool-providers/disconnect-fixture/connections/conn-owned?toolkit=other")
            .await;
    assert_eq!(wrong_toolkit.status(), StatusCode::FORBIDDEN);
    let response = disconnect(
        "/api/tool-providers/disconnect-fixture/connections/conn-owned?toolkit=disconnect-toolkit",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1_048_576)
        .await
        .expect("bounded disconnect response");
    let body: Value = serde_json::from_slice(&body).expect("JSON disconnect response");
    assert_eq!(body, json!({"ok": true, "revoked": false}));

    let remaining: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT \"authorId\", \"providerId\", \"connectionId\" \
         FROM scarlett_tool_provider_connections \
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

    let missing =
        disconnect("/api/tool-providers/disconnect-fixture/connections/conn-missing").await;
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
async fn mounted_disconnect_honors_resolved_agent_pins_and_force() {
    let db = start_db().await;
    let url = db.url();
    let storage = storage_at(&url);
    crate::fresh_schema::ensure_public_schema(
        &mut *storage
            .pool
            .acquire()
            .await
            .expect("acquire schema connection"),
    )
    .await
    .expect("create native public schema");
    sqlx::query(
        "INSERT INTO scarlett_tool_provider_connections \
         (\"authorId\", \"providerId\", \"connectionId\", toolkit, scope, \"createdAt\", \"updatedAt\") \
         VALUES ('local', 'disconnect-pins-fixture', 'conn-pinned', 'tools', 'per-author', now(), now()), \
                ('local', 'disconnect-pins-fixture', 'conn-array', 'tools', 'per-author', now(), now()), \
                ('local', 'disconnect-pins-fixture', 'conn-not-active', 'tools', 'per-author', now(), now()), \
                ('local', 'disconnect-pins-fixture', 'conn-free', 'tools', 'per-author', now(), now())",
    )
    .execute(&storage.pool)
    .await
    .expect("seed connection rows");
    sqlx::query("UPDATE scarlett_tool_provider_connections SET org_id = 'local', project_id = $1::uuid WHERE \"providerId\" = 'disconnect-pins-fixture'")
        .bind(PROJECT_ID).execute(&storage.pool).await.expect("scope pinned connections");
    crate::units::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&storage.pool)
        .await
        .expect("scope seeded rows");
    sqlx::query(
        r#"INSERT INTO scarlett_agents
           (id, status, "activeVersionId", "authorId", "createdAt", "updatedAt") VALUES
           ('pin-active-agent', 'published', 'pin-active-version', 'peer-a', now(), now()),
           ('pin-cross-agent', 'published', 'pin-active-version', 'peer-f', now(), now()),
           ('pin-fallback-agent', 'draft', NULL, 'peer-b', now(), now()),
           ('pin-malformed-agent', 'published', 'pin-malformed-version', 'peer-c', now(), now()),
           ('pin-scalar-agent', 'published', 'pin-scalar-version', 'peer-d', now(), now()),
           ('pin-null-agent', 'published', 'pin-null-version', 'peer-e', now(), now())"#,
    )
    .execute(&storage.pool)
    .await
    .expect("seed agents");
    sqlx::query(
        r#"INSERT INTO scarlett_agent_versions
           (id, "agentId", "versionNumber", name, instructions, model, "toolProviders", "createdAt") VALUES
           ('pin-active-version', 'pin-active-agent', 1, 'Pinned', '', '{}'::jsonb, $1::jsonb, now()),
           ('pin-latest-version', 'pin-active-agent', 2, 'Latest draft', '', '{}'::jsonb, $2::jsonb, now()),
           ('pin-fallback-version', 'pin-fallback-agent', 2, 'Fallback latest', '', '{}'::jsonb, $3::jsonb, now()),
           ('pin-fallback-old-version', 'pin-fallback-agent', 1, 'Fallback older', '', '{}'::jsonb, $6::jsonb, now()),
           ('pin-malformed-version', 'pin-malformed-agent', 1, 'Malformed', '', '{}'::jsonb, $4::jsonb, now()),
           ('pin-scalar-version', 'pin-scalar-agent', 1, 'Scalar', '', '{}'::jsonb, $5::jsonb, now()),
           ('pin-null-version', 'pin-null-agent', 1, 'Null', '', '{}'::jsonb, 'null'::jsonb, now())"#,
    )
    .bind(json!({
        "sample-tools": {"connections": {
            "first": [{"connectionId": "conn-pinned"}, 7, null, {"connectionId": "conn-pinned"}],
            "second": [{"connectionId": "conn-pinned"}]
        }}
    }))
    .bind(json!({"sample-tools": {"connections": {"newer": [{"connectionId": "conn-not-active"}]}}}))
    .bind(json!([{"connections": [[
        {"connectionId": "conn-array"},
        {"connectionId": "conn-pinned"},
        {"connectionId": "conn-pinned"}
    ]]}]))
    .bind(json!({"null-connections": {"connections": null}, "scalar-connections": {"connections": 7}}))
    .bind(json!("invalid-root-shape"))
    .bind(json!({"sample-tools": {"connections": {"old": [{"connectionId": "conn-not-active"}]}}}))
    .execute(&storage.pool)
    .await
    .expect("seed resolved agent versions");
    sqlx::query("UPDATE scarlett_agents SET org_id = 'local', project_id = $1::uuid WHERE id LIKE 'pin-%'")
        .bind(PROJECT_ID).execute(&storage.pool).await.expect("scope pinned agents");
    sqlx::query("UPDATE scarlett_agent_versions SET org_id = 'local', project_id = $1::uuid WHERE id LIKE 'pin-%'")
        .bind(PROJECT_ID).execute(&storage.pool).await.expect("scope pinned versions");

    let router = mounted(&url, ProviderRegistryConfig::default());
    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-pinned",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "Connection conn-pinned is still pinned by 3 agent(s). Pass ?force=true to disconnect anyway."})
    );
    assert!(connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-pinned?toolkit=wrong",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error": "You do not have permission to disconnect this connection"})
    );
    assert!(connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-pinned?force=false",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "Connection conn-pinned is still pinned by 3 agent(s). Pass ?force=true to disconnect anyway."})
    );
    assert!(connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-pinned?force=true",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok": true, "revoked": false}));
    assert!(!connection_exists(&storage.pool, "conn-pinned").await);

    let (status, body) = json_response(
        delete(
            &router,
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-array",
        )
        .await,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "Connection conn-array is still pinned by 1 agent(s). Pass ?force=true to disconnect anyway."})
    );
    assert!(connection_exists(&storage.pool, "conn-array").await);

    for (connection_id, path) in [
        (
            "conn-not-active",
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-not-active",
        ),
        (
            "conn-free",
            "/api/tool-providers/disconnect-pins-fixture/connections/conn-free",
        ),
    ] {
        let (status, body) = json_response(delete(&router, path).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok": true, "revoked": false}));
        assert!(!connection_exists(&storage.pool, connection_id).await);
    }
}

#[path = "providers-registry-limit-tests.rs"]
mod registry_limit_tests;

#[path = "providers-composio-tests.rs"]
mod composio_tests;

#[path = "../http/mounted-contracts/providercatalog.rs"]
mod providercatalog;

#[path = "../http/mounted-contracts/providerusage.rs"]
mod providerusage;
