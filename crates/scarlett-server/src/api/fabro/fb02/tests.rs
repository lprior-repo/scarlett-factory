use super::router_with_state;
use super::store::{InstallState, ORG, PROJECT};
use crate::units::SandboxEnvKey;
use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;
use axum::body::{Body, to_bytes};
use axum::extract::Path;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::error::Error;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower::ServiceExt;
const TOKEN: &str = "install-test-token";
const LLM_KEY: &str = "llm-secret";
const GITHUB_KEY: &str = "github-secret";
const AWS_SECRET: &str = "secret-key";
const DAYTONA_KEY: &str = "daytona-secret";
type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;
struct Fixture {
    app: Router,
    pool: PgPool,
    key: SandboxEnvKey,
    _db: ReplayDb,
}
struct ServerGuard(JoinHandle<std::io::Result<()>>);
impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    let key = SandboxEnvKey::from_config("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=")
        .ok_or("invalid test key")?;
    let state = InstallState::for_test(
        storage.pool.clone(),
        key.clone(),
        storage.provider_check_client.clone(),
        TOKEN,
    )
    .with_local_root("/install-test/objects");
    Ok(Fixture {
        app: router_with_state(state),
        pool: storage.pool,
        key,
        _db: db,
    })
}
async fn request(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    authorized: bool,
) -> TestResult<(StatusCode, HeaderMap, Value)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json");
    if authorized {
        builder = builder.header("x-install-token", TOKEN);
    }
    let request =
        builder.body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 4_194_304).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    Ok((status, headers, body))
}
async fn put(app: &Router, path: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    let (status, _, body) = request(
        app,
        Method::PUT,
        &format!("{path}?token={TOKEN}"),
        Some(body),
        false,
    )
    .await?;
    Ok((status, body))
}
async fn upstream() -> TestResult<(String, ServerGuard)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/v1/messages", post(anthropic))
        .route("/v1/chat/completions", post(openai))
        .route(
            "/v1beta/models/gemini-2.5-flash:generateContent",
            post(gemini),
        )
        .route("/user", get(github_user))
        .route("/app-manifests/{code}/conversions", post(github_conversion))
        .route("/sandbox", get(daytona_sandboxes))
        .route("/api-keys/current", get(daytona_key))
        .route("/{bucket}", get(s3_bucket));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((format!("http://{address}"), ServerGuard(server)))
}
async fn anthropic(headers: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(
        headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(LLM_KEY)
    );
    assert_eq!(body["max_tokens"], 8);
    Json(json!({"content": [{"type": "text", "text": "OK"}]}))
}
async fn openai(headers: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer llm-secret")
    );
    assert_eq!(body["stream"], false);
    Json(json!({"choices": [{"message": {"content": "OK"}}]}))
}
async fn gemini(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(
        headers
            .get("x-goog-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(LLM_KEY)
    );
    Json(json!({"candidates": [{"content": {"parts": [{"text": "OK"}]}}]}))
}
async fn github_user(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer github-secret")
    );
    Json(json!({"login": "octocat"}))
}
async fn github_conversion(Path(code): Path<String>) -> impl IntoResponse {
    assert_eq!(code, "manifest_code-1");
    Json(
        json!({"id": 42, "slug": "scarlett-test", "client_id": "client-id", "client_secret": "client-secret", "webhook_secret": "**redacted**", "pem": "private-key"}),
    )
}
async fn daytona_sandboxes(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer daytona-secret")
    );
    Json(json!({"items": [], "nextCursor": null}))
}
async fn daytona_key() -> impl IntoResponse {
    Json(json!({"permissions": ["write:snapshots", "write:sandboxes"]}))
}
async fn s3_bucket(Path(bucket): Path<String>, headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(bucket, "artifacts-test");
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=access-key/"));
    assert!(authorization.contains("/us-east-1/s3/aws4_request"));
    assert!(headers.contains_key("x-amz-date"));
    assert_eq!(
        headers
            .get("x-amz-content-sha256")
            .and_then(|value| value.to_str().ok()),
        Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
    );
    (StatusCode::OK, "<?xml version=\"1.0\"?><ListBucketResult/>")
}
fn configured_state(fixture: &Fixture, base: &str) -> InstallState {
    InstallState::for_test(
        fixture.pool.clone(),
        fixture.key.clone(),
        Default::default(),
        TOKEN,
    )
    .with_local_root("/install-test/objects")
    .with_provider_base_url("anthropic", base)
    .with_provider_base_url("openai", base)
    .with_provider_base_url("gemini", base)
    .with_github_api_base_url(base)
    .with_daytona_api_base_url(base)
    .with_s3_endpoint(base)
}
async fn stored_secrets(fixture: &Fixture) -> TestResult<Value> {
    let stored: Option<String> = sqlx::query_scalar("SELECT secrets FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2 AND id = 'default'")
        .bind(ORG).bind(PROJECT).fetch_one(&fixture.pool).await?;
    let stored = stored.ok_or("missing encrypted secrets")?;
    for secret in [
        LLM_KEY,
        GITHUB_KEY,
        AWS_SECRET,
        DAYTONA_KEY,
        "client-secret",
        "private-key",
    ] {
        assert!(!stored.contains(secret));
    }
    Ok(fixture.key.decrypt(&stored)?)
}
#[tokio::test]
async fn session_requires_token_and_redacts_persisted_secrets() -> TestResult {
    let fixture = fixture().await?;
    let (status, _, _) =
        request(&fixture.app, Method::GET, "/install/session", None, false).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, body) = request(
        &fixture.app,
        Method::GET,
        &format!("/install/session?token={TOKEN}"),
        None,
        false,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["completed_steps"], json!([]));
    assert_eq!(
        body["prefill"]["object_store_local_root"],
        "/install-test/objects"
    );
    let (status, _) = put(
        &fixture.app,
        "/install/llm",
        json!({"providers": [{"provider": "openai", "api_key": LLM_KEY}]}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(
        &fixture.app,
        "/install/github/token",
        json!({"token": GITHUB_KEY, "username": "octocat"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, body) = request(&fixture.app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(body["completed_steps"], json!(["llm", "github"]));
    assert_eq!(
        body["llm"],
        json!({"providers": [{"provider": "openai", "configured": true}]})
    );
    assert_eq!(
        body["github"],
        json!({"strategy": "token", "username": "octocat", "token_saved": true, "app_secrets_saved": false})
    );
    assert!(!body.to_string().contains(LLM_KEY));
    assert!(!body.to_string().contains(GITHUB_KEY));
    let decrypted = stored_secrets(&fixture).await?;
    assert_eq!(decrypted["llm"]["providers"][0]["api_key"], LLM_KEY);
    assert_eq!(decrypted["github"]["token"], GITHUB_KEY);
    Ok(())
}
#[tokio::test]
async fn configuration_validation_and_secret_reuse_match_install_contract() -> TestResult {
    let fixture = fixture().await?;
    let (status, body) = put(
        &fixture.app,
        "/install/server",
        json!({"canonical_url": "https://example.com/"}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("trailing slash"))
    );
    let (status, _) = put(
        &fixture.app,
        "/install/server",
        json!({"canonical_url": "https://example.com"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(
        &fixture.app,
        "/install/object-store",
        json!({"provider": "local", "bucket": "forbidden"}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = put(
        &fixture.app,
        "/install/object-store",
        json!({"provider": "local"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(&fixture.app, "/install/object-store", json!({"provider": "s3", "bucket": "artifacts-test", "region": "us-east-1", "credential_mode": "access_key", "access_key_id": "access-key", "secret_access_key": AWS_SECRET})).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(&fixture.app, "/install/object-store", json!({"provider": "s3", "bucket": "artifacts-test", "region": "us-east-1", "credential_mode": "access_key"})).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(
        &fixture.app,
        "/install/sandbox",
        json!({"provider": "daytona", "api_key": DAYTONA_KEY}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(
        &fixture.app,
        "/install/sandbox",
        json!({"provider": "daytona"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, _, body) = request(&fixture.app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(body["object_store"]["manual_credentials_saved"], true);
    assert_eq!(body["sandbox"]["api_key_saved"], true);
    assert!(!body.to_string().contains(AWS_SECRET));
    assert!(!body.to_string().contains(DAYTONA_KEY));
    let decrypted = stored_secrets(&fixture).await?;
    assert_eq!(decrypted["object_store"]["secret_access_key"], AWS_SECRET);
    assert_eq!(decrypted["sandbox"]["api_key"], DAYTONA_KEY);
    Ok(())
}
#[tokio::test]
async fn provider_probes_use_configured_upstreams_and_credentials() -> TestResult {
    let fixture = fixture().await?;
    let (base, _server) = upstream().await?;
    let app = router_with_state(configured_state(&fixture, &base));
    let (status, _) = put(&app, "/install/llm", json!({"providers": [{"provider": "anthropic", "api_key": LLM_KEY}, {"provider": "openai", "api_key": LLM_KEY}, {"provider": "gemini", "api_key": LLM_KEY}]})).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(
        &app,
        "/install/github/token",
        json!({"token": GITHUB_KEY, "username": "octocat"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(
        &app,
        "/install/sandbox",
        json!({"provider": "daytona", "api_key": DAYTONA_KEY}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = put(&app, "/install/object-store", json!({"provider": "s3", "bucket": "artifacts-test", "region": "us-east-1", "credential_mode": "access_key", "access_key_id": "access-key", "secret_access_key": AWS_SECRET})).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    for provider in ["anthropic", "openai", "gemini"] {
        let (status, _, body) = request(
            &app,
            Method::POST,
            "/install/llm/test",
            Some(json!({"provider": provider, "api_key": LLM_KEY})),
            true,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{provider}: {body}");
        assert_eq!(body["ok"], true);
    }
    let (status, _, body) = request(
        &app,
        Method::POST,
        "/install/github/token/test",
        Some(json!({"token": GITHUB_KEY})),
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["username"], "octocat");
    let (status, _, _) = request(
        &app,
        Method::POST,
        "/install/sandbox/test",
        Some(json!({"provider": "daytona"})),
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = request(&app, Method::POST, "/install/object-store/test", Some(json!({"provider": "s3", "bucket": "artifacts-test", "region": "us-east-1", "credential_mode": "access_key"})), true).await?;
    assert_eq!(status, StatusCode::OK);
    let root = tempfile::tempdir()?;
    let app = router_with_state(
        InstallState::for_test(
            fixture.pool.clone(),
            fixture.key.clone(),
            Default::default(),
            TOKEN,
        )
        .with_local_root(root.path().to_str().ok_or("invalid test path")?),
    );
    let (status, _, body) = request(
        &app,
        Method::POST,
        "/install/object-store/test",
        Some(json!({"provider": "local"})),
        true,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["ok"], true);
    Ok(())
}
#[tokio::test]
async fn github_app_callback_is_single_use_and_persists_only_redacted_state() -> TestResult {
    let fixture = fixture().await?;
    let (base, _server) = upstream().await?;
    let app = router_with_state(configured_state(&fixture, &base));
    let (status, _) = put(
        &app,
        "/install/server",
        json!({"canonical_url": "https://example.com"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, body) = request(&app, Method::POST, "/install/github/app/manifest", Some(json!({"owner": {"kind": "org", "slug": "scarlett"}, "app_name": "Scarlett Test", "allowed_username": "octocat"})), true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["github_form_action"],
        "https://github.com/organizations/scarlett/settings/apps/new"
    );
    assert_eq!(
        body["manifest"]["redirect_url"],
        "https://example.com/install/github/app/redirect"
    );
    let nonce = body["state"].as_str().ok_or("missing state")?.to_owned();
    let (status, headers, _) = request(
        &app,
        Method::GET,
        "/install/github/app/redirect?state=wrong-state&code=manifest_code-1",
        None,
        false,
    )
    .await?;
    assert_eq!(status, StatusCode::FOUND);
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or("missing redirect")?;
    assert!(location.contains("invalid-install-github-app-state"));
    assert!(!location.contains(TOKEN));
    let uri = format!("/install/github/app/redirect?state={nonce}&code=manifest_code-1");
    let (status, headers, _) = request(&app, Method::GET, &uri, None, false).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some(format!("/install/github/done?token={TOKEN}").as_str())
    );
    let (status, headers, _) = request(&app, Method::GET, &uri, None, false).await?;
    assert_eq!(status, StatusCode::FOUND);
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or("missing redirect")?;
    assert!(location.contains("missing-install-github-app-state"));
    assert!(!location.contains(TOKEN));
    let (_, _, body) = request(&app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(body["github"]["strategy"], "app");
    assert_eq!(body["github"]["slug"], "scarlett-test");
    assert!(!body.to_string().contains("client-secret"));
    assert!(!body.to_string().contains("private-key"));
    let decrypted = stored_secrets(&fixture).await?;
    assert_eq!(decrypted["github"]["client_secret"], "client-secret");
    assert_eq!(decrypted["github"]["pem"], "private-key");
    Ok(())
}
#[tokio::test]
async fn restart_rotates_token_for_every_route_and_finish() -> TestResult {
    let fixture = fixture().await?;
    complete_steps(&fixture.app).await?;
    let old_token = TOKEN;
    let new_token = concat!("rotated-", "install-token");
    let restarted = router_with_state(
        InstallState::for_test(
            fixture.pool.clone(),
            fixture.key.clone(),
            Default::default(),
            new_token,
        )
        .with_local_root("/install-test/objects"),
    );
    let old = Request::builder()
        .method(Method::GET)
        .uri("/install/session")
        .header(header::HOST, "localhost")
        .header("x-install-token", old_token)
        .body(Body::empty())?;
    assert_eq!(
        restarted.clone().oneshot(old).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let old_finish = Request::builder()
        .method(Method::POST)
        .uri("/install/finish")
        .header(header::HOST, "localhost")
        .header("x-install-token", old_token)
        .body(Body::empty())?;
    assert_eq!(
        restarted.clone().oneshot(old_finish).await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let (status, _, body) = request(
        &restarted,
        Method::GET,
        &format!("/install/session?token={new_token}"),
        None,
        false,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["completed_steps"].as_array().map(Vec::len), Some(5));
    let finish = Request::builder()
        .method(Method::POST)
        .uri("/install/finish")
        .header(header::HOST, "localhost")
        .header("x-install-token", new_token)
        .body(Body::empty())?;
    assert_eq!(
        restarted.oneshot(finish).await?.status(),
        StatusCode::ACCEPTED
    );
    Ok(())
}

async fn complete_steps(app: &Router) -> TestResult {
    complete_steps_with_token(app, TOKEN).await
}
async fn complete_steps_with_token(app: &Router, token: &str) -> TestResult {
    for (path, body) in [
        (
            "/install/server",
            json!({"canonical_url": "https://example.com"}),
        ),
        ("/install/object-store", json!({"provider": "local"})),
        ("/install/sandbox", json!({"provider": "docker"})),
        ("/install/llm", json!({"providers": []})),
        (
            "/install/github/token",
            json!({"token": GITHUB_KEY, "username": "octocat"}),
        ),
    ] {
        let (status, _, _) = request(
            app,
            Method::PUT,
            &format!("{path}?token={token}"),
            Some(body),
            false,
        )
        .await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}");
    }
    Ok(())
}
#[tokio::test]
async fn finish_validates_steps_returns_dev_token_and_closes_every_route() -> TestResult {
    let fixture = fixture().await?;
    let (status, _, body) =
        request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body["errors"][0]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("server"))
    );
    complete_steps(&fixture.app).await?;
    let (status, _, body) =
        request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["status"], "completing");
    assert_eq!(body["restart_url"], "https://example.com");
    assert!(body["dev_token"].as_str().is_some_and(|token| {
        token.strip_prefix("fabro_dev_").is_some_and(|suffix| {
            suffix.len() == 64
                && suffix.chars().all(|character| {
                    character.is_ascii_hexdigit() && !character.is_ascii_uppercase()
                })
        })
    }));
    let (status, _, _) =
        request(&fixture.app, Method::GET, "/install/session", None, false).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = request(
        &fixture.app,
        Method::PUT,
        "/install/server",
        Some(json!({"canonical_url": "https://other.example"})),
        false,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let finished = sqlx::query_as::<_, (bool, Option<String>, String)>(
        "SELECT finished_at IS NOT NULL, secrets, token_hash FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2 AND id = 'default'",
    )
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert!(finished.0);
    assert!(finished.1.is_none());
    assert!(finished.2.is_empty());
    let vault = scarlett_runtime::api_vault::VaultStore::from_config_key(
        fixture.pool.clone(),
        "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
    )?;
    let scope = scarlett_runtime::api_vault::VaultScope::new(ORG, PROJECT)?;
    assert_eq!(
        vault
            .secret_value(&scope, "GITHUB_ACCESS_TOKEN")
            .await?
            .as_deref(),
        Some(GITHUB_KEY)
    );
    assert_eq!(
        vault
            .secret_value(&scope, "SCARLETT_DEV_TOKEN")
            .await?
            .as_deref(),
        body["dev_token"].as_str()
    );
    assert!(
        vault
            .secret_value(&scope, "SCARLETT_SESSION_SECRET")
            .await?
            .is_some_and(|secret| secret.len() == 64)
    );
    Ok(())
}
#[tokio::test]
async fn finish_creates_first_project_and_preserves_existing_environment_edits() -> TestResult {
    let fixture = fixture().await?;
    complete_steps(&fixture.app).await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    let projects = sqlx::query_as::<_, (String, String)>(
        "SELECT id::text, name FROM factory_projects WHERE org_id = $1",
    )
    .bind(ORG)
    .fetch_all(&fixture.pool)
    .await?;
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].1, "Default");
    let environment = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT provider, image_docker FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 AND id = 'default'",
    )
    .bind(ORG)
    .bind(&projects[0].0)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(environment.0, "docker");
    assert_eq!(environment.1.as_deref(), Some("buildpack-deps:noble"));
    sqlx::query(
        "UPDATE scarlett_api_environments SET image_docker = 'edited:latest' WHERE org_id = $1 AND project_id = $2 AND id = 'default'",
    )
    .bind(ORG)
    .bind(&projects[0].0)
    .execute(&fixture.pool)
    .await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let edited: String = sqlx::query_scalar(
        "SELECT image_docker FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 AND id = 'default'",
    )
    .bind(ORG)
    .bind(&projects[0].0)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(edited, "edited:latest");
    Ok(())
}

#[tokio::test]
async fn finish_does_not_seed_existing_projects_or_recreate_deleted_defaults() -> TestResult {
    let fixture = fixture().await?;
    let (status, _, _) = request(&fixture.app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(status, StatusCode::OK);
    for (id, name) in [
        ("a1000000-0000-4000-8000-000000000001", "Existing one"),
        ("a1000000-0000-4000-8000-000000000002", "Existing two"),
    ] {
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, $2, $2, $3, now(), now())",
        )
        .bind(id)
        .bind(ORG)
        .bind(name)
        .execute(&fixture.pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO scarlett_api_environments (org_id, project_id, id, revision, provider, network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal, labels_json, env_json) VALUES ($1, 'a1000000-0000-4000-8000-000000000001', 'default', 'edited', 'docker', 'allow_all', '[]', false, true, '{}', '{}')",
    )
    .bind(ORG)
    .execute(&fixture.pool)
    .await?;
    complete_steps(&fixture.app).await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_projects WHERE org_id = $1")
        .bind(ORG)
        .fetch_one(&fixture.pool)
        .await?;
    assert_eq!(count, 2);
    let environments: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_api_environments WHERE org_id = $1 AND id = 'default'",
    )
    .bind(ORG)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(environments, 1);
    let edited: String = sqlx::query_scalar(
        "SELECT revision FROM scarlett_api_environments WHERE org_id = $1 AND project_id = 'a1000000-0000-4000-8000-000000000001' AND id = 'default'",
    )
    .bind(ORG)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(edited, "edited");
    sqlx::query(
        "DELETE FROM scarlett_api_environments WHERE org_id = $1 AND project_id = 'a1000000-0000-4000-8000-000000000001' AND id = 'default'",
    )
    .bind(ORG)
    .execute(&fixture.pool)
    .await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_api_environments WHERE org_id = $1 AND project_id = 'a1000000-0000-4000-8000-000000000001' AND id = 'default'",
    )
    .bind(ORG)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(remaining, 0);
    Ok(())
}

#[tokio::test]
async fn finish_reports_daytona_as_not_implemented_without_completing_install() -> TestResult {
    let fixture = fixture().await?;
    complete_steps(&fixture.app).await?;
    let (status, _) = put(
        &fixture.app,
        "/install/sandbox",
        json!({"provider": "daytona", "api_key": DAYTONA_KEY}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, body) =
        request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "NOT_IMPLEMENTED");
    assert!(!body.to_string().contains(DAYTONA_KEY));
    let projects: i64 =
        sqlx::query_scalar("SELECT count(*) FROM factory_projects WHERE org_id = $1")
            .bind(ORG)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(projects, 0);
    let finished: bool = sqlx::query_scalar("SELECT finished_at IS NOT NULL FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2 AND id = 'default'")
        .bind(ORG)
        .bind(PROJECT)
        .fetch_one(&fixture.pool)
        .await?;
    assert!(!finished);
    Ok(())
}

#[tokio::test]
async fn finish_reports_remote_object_storage_as_not_implemented() -> TestResult {
    let fixture = fixture().await?;
    complete_steps(&fixture.app).await?;
    let (status, _) = put(
        &fixture.app,
        "/install/object-store",
        json!({
            "provider": "s3",
            "bucket": "install-test",
            "region": "us-east-1",
            "credential_mode": "access_key",
            "access_key_id": "install-access",
            "secret_access_key": AWS_SECRET,
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, body) =
        request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "NOT_IMPLEMENTED");
    assert!(!body.to_string().contains(AWS_SECRET));
    let finished: bool = sqlx::query_scalar("SELECT finished_at IS NOT NULL FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2 AND id = 'default'")
        .bind(ORG)
        .bind(PROJECT)
        .fetch_one(&fixture.pool)
        .await?;
    assert!(!finished);
    Ok(())
}

#[tokio::test]
async fn finish_reports_disallowed_local_sandbox_as_not_implemented() -> TestResult {
    let fixture = fixture().await?;
    complete_steps(&fixture.app).await?;
    let (status, _) = put(
        &fixture.app,
        "/install/sandbox",
        json!({"provider": "docker", "allow_local": false}),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, body) =
        request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "NOT_IMPLEMENTED");
    let finished: bool = sqlx::query_scalar("SELECT finished_at IS NOT NULL FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2 AND id = 'default'")
        .bind(ORG)
        .bind(PROJECT)
        .fetch_one(&fixture.pool)
        .await?;
    assert!(!finished);
    Ok(())
}

#[tokio::test]
async fn failed_environment_seed_rolls_back_project_and_install_completion() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query(
        "CREATE FUNCTION public.reject_fb02_environment_seed() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'forced seed failure'; END; $$",
    )
    .execute(&fixture.pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER reject_fb02_environment_seed BEFORE INSERT ON public.scarlett_api_environments FOR EACH ROW EXECUTE FUNCTION public.reject_fb02_environment_seed()",
    )
    .execute(&fixture.pool)
    .await?;
    complete_steps(&fixture.app).await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let projects: i64 =
        sqlx::query_scalar("SELECT count(*) FROM factory_projects WHERE org_id = $1")
            .bind(ORG)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(projects, 0);
    let finished: bool = sqlx::query_scalar(
        "SELECT finished_at IS NOT NULL FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2 AND id = 'default'",
    )
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert!(!finished);
    sqlx::query("DROP TRIGGER reject_fb02_environment_seed ON public.scarlett_api_environments")
        .execute(&fixture.pool)
        .await?;
    sqlx::query("DROP FUNCTION public.reject_fb02_environment_seed()")
        .execute(&fixture.pool)
        .await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    Ok(())
}

#[tokio::test]
async fn existing_project_without_session_row_never_reopens_install() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ('a1000000-0000-4000-8000-000000000001', $1, $1, 'Existing', now(), now())",
    )
    .bind(ORG)
    .execute(&fixture.pool)
    .await?;
    for (method, path) in [
        (Method::GET, "/install/session"),
        (Method::POST, "/install/finish"),
        (Method::PUT, "/install/server"),
    ] {
        let (status, _, _) = request(&fixture.app, method, path, None, true).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2",
    )
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(sessions, 0);
    Ok(())
}

#[tokio::test]
async fn existing_user_and_vault_credentials_without_session_row_never_reopen_install() -> TestResult
{
    for table in ["user_default_models", "scarlett_api_secrets"] {
        let fixture = fixture().await?;
        match table {
            "user_default_models" => {
                sqlx::query(
                    "INSERT INTO user_default_models (id, org_id, user_id, model_id, updated_at) VALUES ('a1000000-0000-4000-8000-000000000001', $1, 'existing-user', 'model', now())",
                )
                .bind(ORG)
                .execute(&fixture.pool)
                .await?;
            }
            "scarlett_api_secrets" => {
                sqlx::query(
                    "INSERT INTO scarlett_api_secrets (org_id, project_id, name, secret_type, value_enc) VALUES ($1, $2, 'EXISTING_CREDENTIAL', 'token', 'encrypted')",
                )
                .bind(ORG)
                .bind(PROJECT)
                .execute(&fixture.pool)
                .await?;
            }
            _ => return Err("unexpected credential table".into()),
        }
        let (status, _, _) =
            request(&fixture.app, Method::GET, "/install/session", None, true).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{table}");
    }
    Ok(())
}

#[tokio::test]
async fn configured_credentials_close_install_routes_without_session_row() -> TestResult {
    let fixture = fixture().await?;
    let state = InstallState::for_test(
        fixture.pool.clone(),
        fixture.key.clone(),
        rig_reqwest::reqwest::Client::new(),
        TOKEN,
    )
    .with_install_allowed(false);
    let app = router_with_state(state);
    let (status, _, _) = request(&app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2",
    )
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(sessions, 0);
    Ok(())
}

#[tokio::test]
async fn concurrent_admission_creates_one_session_and_preserves_state() -> TestResult {
    let fixture = fixture().await?;
    let first = fixture.app.clone();
    let second = fixture.app.clone();
    let (one, two) = tokio::join!(
        request(
            &first,
            Method::PUT,
            "/install/server",
            Some(json!({"canonical_url": "https://one.example"})),
            true
        ),
        request(
            &second,
            Method::PUT,
            "/install/server",
            Some(json!({"canonical_url": "https://two.example"})),
            true
        ),
    );
    assert_eq!(one?.0, StatusCode::NO_CONTENT);
    assert_eq!(two?.0, StatusCode::NO_CONTENT);
    let sessions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_install_session WHERE org_id = $1 AND project_id = $2",
    )
    .bind(ORG)
    .bind(PROJECT)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(sessions, 1);
    let (status, _, body) =
        request(&fixture.app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["completed_steps"], json!(["server"]));
    Ok(())
}

#[tokio::test]
async fn database_failure_during_admission_never_serves_install() -> TestResult {
    let fixture = fixture().await?;
    sqlx::query("DROP TABLE public.scarlett_install_session")
        .execute(&fixture.pool)
        .await?;
    for (method, path) in [
        (Method::GET, "/install/session"),
        (Method::POST, "/install/finish"),
        (Method::PUT, "/install/server"),
    ] {
        let (status, _, _) = request(&fixture.app, method, path, None, true).await?;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "{method} {path} must fail closed"
        );
    }
    Ok(())
}

#[tokio::test]
async fn empty_database_without_session_row_still_allows_install() -> TestResult {
    let fixture = fixture().await?;
    let (status, _, body) =
        request(&fixture.app, Method::GET, "/install/session", None, true).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["completed_steps"], json!([]));
    Ok(())
}

#[tokio::test]
async fn malformed_json_is_rejected_before_authentication_and_closed_install_wins() -> TestResult {
    let fixture = fixture().await?;
    let malformed = Request::builder()
        .method(Method::PUT)
        .uri("/install/server")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{"))?;
    let response = fixture.app.clone().oneshot(malformed).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    complete_steps(&fixture.app).await?;
    let (status, _, _) = request(&fixture.app, Method::POST, "/install/finish", None, true).await?;
    assert_eq!(status, StatusCode::ACCEPTED);
    let closed = Request::builder()
        .method(Method::PUT)
        .uri("/install/server")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{"))?;
    let response = fixture.app.oneshot(closed).await?;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    Ok(())
}
