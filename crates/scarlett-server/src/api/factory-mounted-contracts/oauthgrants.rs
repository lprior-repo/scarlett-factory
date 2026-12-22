use super::*;
use axum::{Json, routing::post};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

async fn issuer() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let routes = Router::new()
        .route("/paste", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["code"], "fixture-paste");
            assert_eq!(body["grant_type"], "authorization_code");
            assert_eq!(body["state"], body["code_verifier"]);
            assert!(body["code_verifier"].as_str().is_some_and(|s| !s.is_empty()));
            Json(json!({"access_token":"paste-access", "refresh_token":"paste-refresh", "expires_in":3600}))
        }))
        .route("/api/accounts/deviceauth/usercode", post(|| async {
            Json(json!({"user_code":"ABC-XYZ","device_auth_id":"device-fixture", "interval":60}))
        }))
        .route("/api/accounts/deviceauth/token", post(|Json(body): Json<Value>| async move {
            assert_eq!(body, json!({"device_auth_id":"device-fixture", "user_code":"ABC-XYZ"}));
            Json(json!({"authorization_code":"fixture-device", "code_verifier":"device-verifier"}))
        }))
        .route("/oauth/token", post(|body: String| async move {
            let fields = form_urlencoded::parse(body.as_bytes()).collect::<std::collections::HashMap<_,_>>();
            assert_eq!(fields["code"], "fixture-device");
            assert_eq!(fields["code_verifier"], "device-verifier");
            let claims = URL_SAFE_NO_PAD.encode(json!({"chatgpt_account_id":"fixture-account"}).to_string());
            Json(json!({"access_token":"device-access", "refresh_token":"device-refresh", "id_token":format!("header.{claims}.signature")}))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, routes).await });
    let name = std::thread::current()
        .name()
        .ok_or("unnamed test")?
        .to_owned();
    let output = timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &name, "--nocapture"])
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").ok_or("missing PostgreSQL tool path")?,
            )
            .env("SCARLETT_OAUTH_CONTRACT", &name)
            .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
            .env(
                "SCARLETT_PARITY_ANTHROPIC_TOKEN_URL",
                format!("{base}/paste"),
            )
            .env("SCARLETT_PARITY_OPENAI_AUTH_URL", base)
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_OFFLINE", "true")
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    server.abort();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    eprint!("{stderr}");
    Ok(())
}

async fn complete_once(router: &Router, path: &str, request: Value) -> TestResult {
    let (status, reply) = send(router, Method::POST, path, Some(request.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply, json!({"status":"complete", "ok":true}));
    let (status, reply) = send(router, Method::POST, path, Some(request)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{reply}");
    assert_eq!(reply["error"], "session_not_found");
    Ok(())
}

#[tokio::test]
async fn mounted_oauth_grants_persist_once_at_the_requested_scope() -> TestResult {
    if std::env::var_os("SCARLETT_OAUTH_CONTRACT").is_none() {
        return issuer().await;
    }
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let (status, paste) = send(
        &router,
        Method::POST,
        "/web/config/providers/anthropic/oauth/start",
        Some(json!({"scope":"org"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{paste}");
    let url = url::Url::parse(paste["url"].as_str().ok_or("missing login URL")?)?;
    let state = url
        .query_pairs()
        .find(|(key, _)| key == "state")
        .ok_or("missing state")?
        .1;
    let complete = "/web/config/providers/anthropic/oauth/complete";
    let (status, rejection) = send(
        &router,
        Method::POST,
        complete,
        Some(json!({"sessionId":paste["sessionId"],"code":"fixture-paste#wrong"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(rejection["error"], "Invalid authorization state");
    complete_once(
        &router,
        complete,
        json!({"sessionId":paste["sessionId"],"code":format!("fixture-paste#{state}")}),
    )
    .await?;
    let (status, device) = send(
        &router,
        Method::POST,
        "/web/config/providers/openai/oauth/start",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{device}");
    assert_eq!(device["userCode"], "ABC-XYZ");
    let poll = "/web/config/providers/openai/oauth/poll";
    let request = json!({"sessionId":device["sessionId"]});
    let (status, pending) = send(&router, Method::POST, poll, Some(request.clone())).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(pending["status"], "pending");
    assert!(pending["nextPollMs"].as_i64().is_some_and(|ms| ms > 0));
    sqlx::query("UPDATE oauth_login_sessions SET next_poll_at=now() WHERE session_id=$1")
        .bind(device["sessionId"].as_str().ok_or("missing session")?)
        .execute(&fx.pool)
        .await?;
    complete_once(&router, poll, request).await?;
    let rows = sqlx::query_as::<_, (String,Option<String>)>("SELECT provider,user_id FROM model_provider_credentials WHERE org_id='local' AND type='oauth' ORDER BY provider").fetch_all(&fx.pool).await?;
    assert_eq!(
        rows,
        [
            ("anthropic".into(), None),
            ("openai-codex".into(), Some("local".into()))
        ]
    );
    Ok(())
}
