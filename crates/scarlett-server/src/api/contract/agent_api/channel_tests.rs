use std::{str::FromStr, sync::{Arc, Mutex, OnceLock, atomic::{AtomicBool, Ordering}}};
use axum::{Json, Router, body::Body, http::{HeaderMap, Request, StatusCode}, routing::post};
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tower::ServiceExt;
use uuid::Uuid;
use super::{Registry, configured_routes};
use crate::units::{agent_controller::test_support, contract::{ApiPrincipal, ProjectScope}};

async fn invoke(app: &Router, project: Uuid, action: &str, body: Value) -> anyhow::Result<Value> {
    let response = app.clone().oneshot(Request::builder()
        .extension(crate::connection_metadata::loopback())
        .extension(ApiPrincipal::local(vec![project], Some(project)))
        .extension(ProjectScope::new("local", project))
        .method(if action == "installations" { "GET" } else { "POST" })
        .uri(format!("/api/channels/slack/{action}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536).await?;
    assert_eq!(status, StatusCode::OK, "{action}: {bytes:?}");
    assert!(!String::from_utf8_lossy(&bytes).contains("xoxb-"));
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn slack_installations_reconcile_and_disconnect_only_in_their_project() -> anyhow::Result<()> {
    let active = Arc::new(Mutex::new(vec!["Bearer xoxb-first", "Bearer xoxb-second"]));
    let check = active.clone();
    let revoke = active.clone();
    let fail_revoke = Arc::new(AtomicBool::new(true));
    let fail_revoke_handler = fail_revoke.clone();
    let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
    let received = sent.clone();
    let block_send = Arc::new(AtomicBool::new(false));
    let block_handler = block_send.clone();
    let send_started = Arc::new(tokio::sync::Notify::new());
    let started_handler = send_started.clone();
    let release_send = Arc::new(tokio::sync::Notify::new());
    let release_handler = release_send.clone();
    let check_pool = Arc::new(OnceLock::<sqlx::PgPool>::new());
    let pool_for_check = check_pool.clone();
    let available = Arc::new(AtomicBool::new(false));
    let available_for_check = available.clone();
    let fake = Router::new()
        .route("/auth.test", post(move |headers: HeaderMap| {
            let pool = pool_for_check.clone();
            let available = available_for_check.clone();
            let check = check.clone();
            async move {
            if let Some(pool) = pool.get() {
                let result = tokio::time::timeout(std::time::Duration::from_millis(200),
                    sqlx::query("SELECT 1").execute(pool)).await;
                available.store(matches!(result, Ok(Ok(_))), Ordering::SeqCst);
            }
            let token = headers["authorization"].to_str().unwrap();
            if check.lock().unwrap().contains(&token) {
                Json(json!({"ok":true,"bot_id":"B1"}))
            } else {
                Json(json!({"ok":false,"error":"token_revoked"}))
            }
        }}))
        .route("/chat.postMessage", post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let received = received.clone();
            let blocked = block_handler.clone();
            let started = started_handler.clone();
            let release = release_handler.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer xoxb-first");
                if blocked.load(Ordering::SeqCst) {
                    started.notify_one();
                    release.notified().await;
                }
                received.lock().unwrap().push(body);
                Json(json!({"ok":true,"ts":"123.456"}))
            }
        }))
        .route("/auth.revoke", post(move |headers: HeaderMap| {
            let revoke = revoke.clone();
            let fail_revoke = fail_revoke_handler.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                let token = headers["authorization"].to_str().unwrap();
                let mut active = revoke.lock().unwrap();
                let was_active = active.contains(&token);
                active.retain(|entry| *entry != token);
                if fail_revoke.swap(false, Ordering::SeqCst) {
                    (StatusCode::BAD_GATEWAY, Json(json!({})))
                } else if was_active {
                    (StatusCode::OK, Json(json!({"ok":true,"revoked":true})))
                } else {
                    (StatusCode::OK, Json(json!({"ok":false,"error":"token_revoked"})))
                }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let registry = Registry::slack(format!("http://{}", listener.local_addr()?))?;
    let server = tokio::spawn(async move { axum::serve(listener, fake).await });
    let schema = format!("channel_test_{}", Uuid::new_v4().simple());
    let options = PgConnectOptions::from_str(&std::env::var("SCARLETT_PG_TEST_URL")?)?
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new().max_connections(4).connect_with(options).await?;
    sqlx::query(&format!("CREATE SCHEMA {schema}")).execute(&pool).await?;
    sqlx::query(r#"CREATE TABLE scarlett_channel_installations (
        id text PRIMARY KEY, platform text, "agentId" text, status text, data jsonb,
        "configHash" text, "createdAt" timestamp, "updatedAt" timestamp,
        "createdAtZ" timestamptz DEFAULT now())"#).execute(&pool).await?;
    assert!(check_pool.set(pool.clone()).is_ok());
    let mut storage = test_support::storage_at("postgres://factory@localhost/scarlett_test");
    storage.pool = pool.clone();
    let app = configured_routes(registry).layer(axum::Extension(storage));
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let connect = |token: &str| json!({"agentId":"code-agent", "options":{"botToken":token}});
    let a = invoke(&app, first, "connect", connect("xoxb-first")).await?;
    assert_eq!(a["type"], "immediate");
    assert!(available.load(Ordering::SeqCst));
    assert_eq!(invoke(&app, second, "installations", Value::Null).await?, json!([]));
    let b = invoke(&app, second, "connect", connect("xoxb-second")).await?;
    assert_ne!(a["installationId"], b["installationId"]);
    let stored: Vec<String> = sqlx::query_scalar("SELECT data::text FROM scarlett_channel_installations")
        .fetch_all(&pool).await?;
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|row| !row.contains("xoxb-") && row.contains("scarlett:factory-secret:")));
    sqlx::query(r#"UPDATE scarlett_channel_installations SET "createdAtZ" = NULL, "createdAt" = '2020-02-03 04:05:06' WHERE id = $1"#)
        .bind(a["installationId"].as_str()).execute(&pool).await?;
    let list = invoke(&app, first, "installations", Value::Null).await?;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["id"], a["installationId"]);
    assert_eq!(list[0]["agentId"], "code-agent");
    let reply = invoke(&app, first, "code-agent/messages", json!({"channel":"C1","text":"hello","threadTs":"100.1"})).await?;
    assert_eq!(reply, json!({"channel":"C1","timestamp":"123.456"}));
    assert_eq!(*sent.lock().unwrap(), vec![json!({"channel":"C1","text":"hello","thread_ts":"100.1"})]);
    for body in [json!({"channel":"  ","text":"hello"}), json!({"channel":"C1","text":"hello","threadTs":"\n"})] {
        let rejected = app.clone().oneshot(Request::builder()
            .extension(crate::connection_metadata::loopback())
            .extension(ApiPrincipal::local(vec![first], Some(first)))
            .extension(ProjectScope::new("local", first))
            .method("POST").uri("/api/channels/slack/code-agent/messages")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?).await?;
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
    }
    assert_eq!(sent.lock().unwrap().len(), 1);
    let other = Uuid::new_v4();
    let denied = app.clone().oneshot(Request::builder()
        .extension(crate::connection_metadata::loopback())
        .extension(ApiPrincipal::local(vec![other], Some(other)))
        .extension(ProjectScope::new("local", other))
        .method("POST").uri("/api/channels/slack/code-agent/messages")
        .header("content-type", "application/json")
        .body(Body::from(json!({"channel":"C1","text":"hello"}).to_string()))?).await?;
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert_eq!(sent.lock().unwrap().len(), 1);
    assert_eq!(list[0]["installedAt"], "2020-02-03T04:05:06+00:00");
    active.lock().unwrap().remove(0);
    assert_eq!(invoke(&app, first, "code-agent/reconcile", Value::Null).await?, Value::Null);
    assert_eq!(invoke(&app, first, "installations", Value::Null).await?, json!([]));
    let remaining = invoke(&app, second, "code-agent/reconcile", Value::Null).await?;
    assert_eq!(remaining["id"], b["installationId"]);
    assert_eq!(remaining["status"], "active");
    let disconnect = || app.clone().oneshot(Request::builder()
        .extension(crate::connection_metadata::loopback())
        .extension(ApiPrincipal::local(vec![second], Some(second)))
        .extension(ProjectScope::new("local", second))
        .method("POST").uri("/api/channels/slack/code-agent/disconnect")
        .header("content-type", "application/json")
        .body(Body::from("null")).unwrap());
    assert_eq!(disconnect().await?.status(), StatusCode::BAD_GATEWAY);
    let pending = invoke(&app, second, "installations", Value::Null).await?;
    assert_eq!(pending[0]["status"], "disconnecting");
    assert_eq!(invoke(&app, second, "code-agent/reconcile", Value::Null).await?, Value::Null);
    assert_eq!(invoke(&app, second, "installations", Value::Null).await?, json!([]));
    active.lock().unwrap().push("Bearer xoxb-second");
    invoke(&app, second, "connect", connect("xoxb-second")).await?;
    let (first_result, second_result) = tokio::join!(disconnect(), disconnect());
    let statuses = [first_result?.status(), second_result?.status()];
    assert_eq!(statuses.iter().filter(|&&status| status == StatusCode::OK).count(), 1);
    assert_eq!(statuses.iter().filter(|&&status| status == StatusCode::NOT_FOUND).count(), 1);
    assert!(active.lock().unwrap().is_empty());
    assert_eq!(invoke(&app, second, "installations", Value::Null).await?, json!([]));
    active.lock().unwrap().push("Bearer xoxb-first");
    invoke(&app, first, "connect", connect("xoxb-first")).await?;
    block_send.store(true, Ordering::SeqCst);
    let send_app = app.clone();
    let sending = tokio::spawn(async move {
        invoke(&send_app, first, "code-agent/messages", json!({"channel":"C1","text":"during disconnect"})).await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), send_started.notified()).await?;
    let disconnect_app = app.clone();
    let mut disconnecting = tokio::spawn(async move {
        invoke(&disconnect_app, first, "code-agent/disconnect", Value::Null).await
    });
    assert!(tokio::time::timeout(std::time::Duration::from_millis(300), &mut disconnecting).await.is_err());
    release_send.notify_one();
    assert_eq!(sending.await??["timestamp"], "123.456");
    assert_eq!(disconnecting.await??, json!({"success":true}));
    assert_eq!(invoke(&app, first, "installations", Value::Null).await?, json!([]));
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE")).execute(&pool).await?;
    server.abort();
    Ok(())
}
