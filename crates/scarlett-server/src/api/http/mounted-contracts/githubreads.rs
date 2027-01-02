use super::*;

use axum::{Extension, Json, response::IntoResponse};
use axum::extract::State;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

async fn serve_github(upstream: Router) -> TestResult<(std::net::SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move { let _ = axum::serve(listener, upstream).await; });
    Ok((address, server))
}

async fn github_browser(router: &Router, path: &str, site: &str, cookie: Option<&str>) -> TestResult<HeaderMap> {
    let mut request = Request::builder().method(Method::GET).uri(path)
        .header(header::HOST, "localhost").header("sec-fetch-site", site)
        .extension(crate::connection_metadata::loopback());
    if let Some(cookie) = cookie { request = request.header(header::COOKIE, cookie); }
    let response = router.clone().oneshot(request.body(Body::empty())?).await?;
    assert_eq!(response.status(), StatusCode::FOUND);
    Ok(response.headers().clone())
}

fn redirect_parts(headers: &HeaderMap) -> TestResult<(url::Url, String, String)> {
    let url = url::Url::parse(headers[header::LOCATION].to_str()?)?;
    let state = url.query_pairs().find_map(|(key, value)| (key == "state").then(|| value.into_owned())).ok_or("state absent")?;
    let cookie = headers[header::SET_COOKIE].to_str()?.split(';').next().ok_or("cookie absent")?;
    Ok((url, state, cookie.to_owned()))
}

async fn oauth_exchange(State(expected): State<Arc<tokio::sync::Mutex<Option<String>>>>, request: Request<Body>) -> Result<Json<Value>, StatusCode> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest as _, Sha256};
    if request.headers().get(header::CONTENT_TYPE).is_none_or(|value| value != "application/x-www-form-urlencoded")
        || request.headers().get(header::ACCEPT).is_none_or(|value| value != "application/json") {
        return Err(StatusCode::BAD_REQUEST);
    }
    let body = to_bytes(request.into_body(), 8192).await.map_err(|_| StatusCode::BAD_REQUEST)?;
    let fields: std::collections::HashMap<_, _> = url::form_urlencoded::parse(&body).collect();
    let get = |key| fields.get(key).map(|v| v.as_ref());
    let encoded = get("code_verifier").map(|v| URL_SAFE_NO_PAD.encode(Sha256::digest(v.as_bytes())));
    let expected = expected.lock().await.take();
    if fields.len() != 5 || get("client_id") != Some("fixture-app") || get("client_secret") != Some("fixture-only")
        || get("code") != Some("fixture-code") || get("redirect_uri") != Some("http://localhost/auth/github/callback")
        || expected.is_none() || encoded != expected {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(json!({"access_token":"fixture-user-bearer"})))
}

#[tokio::test]
async fn github_app_browser_install_claim_reaches_provider_and_is_single_use() -> TestResult {
    let fx = fixture().await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    let challenge = Arc::new(tokio::sync::Mutex::new(None));
    let upstream = Router::new().route("/login/oauth/access_token", axum::routing::post(oauth_exchange).with_state(challenge.clone()))
        .route("/user/installations", axum::routing::get(|request: Request<Body>| async move {
            if request.uri().query() != Some("per_page=100&page=1")
                || request.headers().get(header::AUTHORIZATION).is_none_or(|value| value != "Bearer fixture-user-bearer") {
                return Err(StatusCode::BAD_REQUEST);
            }
            Ok(Json(json!({"installations":[{"app_id":17,"id":71,"suspended_at":null,"account":{"login":"fixture-org","type":"Organization"}}]})))
        }));
    let (address, server) = serve_github(upstream).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.github_app = Some(Arc::new(crate::units::github_collaborator::GithubAppAuth::new("17".into(), String::new(), "fixture-app".into(), None)?));
    let router = crate::units::test_app(storage).layer(Extension(crate::units::auth::GithubOAuth {
        client: "fixture-app".into(), secret: "fixture-only".into(),
        token_url: format!("http://{address}/login/oauth/access_token"), api_base: format!("http://{address}"),
    }));
    let start = github_browser(&router, "/auth/github/connect", "none", None).await?;
    let (url, state, cookie) = redirect_parts(&start)?;
    assert_eq!(url.path(), "/apps/fixture-app/installations/new");
    let setup = format!("/auth/github/callback?state={state}&installation_id=71");
    let denied = github_browser(&router, &setup, "cross-site", None).await?;
    assert_eq!(denied[header::LOCATION], "/?github=error");
    let authorized = github_browser(&router, &setup, "cross-site", Some(&cookie)).await?;
    let (url, state, cookie) = redirect_parts(&authorized)?;
    assert_eq!(url.path(), "/login/oauth/authorize");
    *challenge.lock().await = url.query_pairs().find_map(|(k, v)| (k == "code_challenge").then(|| v.into_owned()));
    let finish = format!("/auth/github/callback?state={state}&code=fixture-code");
    let result = github_browser(&router, &finish, "cross-site", Some(&cookie)).await?;
    assert_eq!(result[header::LOCATION], "/?github=connected");
    let invalid = github_browser(&router, &finish, "cross-site", Some(&cookie)).await?;
    assert_eq!(invalid[header::LOCATION], "/?github=error");
    let observed: (i64, Option<String>, Option<String>) = sqlx::query_as("SELECT count(*), min(account_name), min(account_type) FROM source_control_installations WHERE org_id='local' AND integration_id='github' AND external_id='71'")
        .fetch_one(&fx.pool).await?;
    assert_eq!(observed, (1, Some("fixture-org".into()), Some("Organization".into())));
    server.abort();
    Ok(())
}

#[tokio::test]
async fn github_inventory_retries_rate_limits_follows_next_pages_and_preserves_installation() -> TestResult {
    let fx = fixture().await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    let attempts = Arc::new(AtomicUsize::new(0));
    let count = attempts.clone();
    let upstream = Router::new().route("/user/repos", axum::routing::get(move |request: Request<Body>| {
        let count = count.clone();
        async move {
            let index = count.fetch_add(1, Ordering::SeqCst);
            let page = if index == 2 { 2 } else { 1 };
            let query = format!("per_page=100&affiliation=owner%2Ccollaborator%2Corganization_member&sort=pushed&page={page}");
            if request.uri().query() != Some(query.as_str())
                || request.headers().get(header::AUTHORIZATION).is_none_or(|value| value != "Bearer fixture-token") {
                return StatusCode::BAD_REQUEST.into_response();
            }
            if index == 0 { return (StatusCode::FORBIDDEN, [(header::RETRY_AFTER, "0")]).into_response(); }
            if index == 3 { return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "60")]).into_response(); }
            let body = Json(json!([{"id":page,"full_name":format!("octo/repo-{page}"),"pushed_at":format!("2026-01-0{page}")} ]));
            if page == 1 {
                return ([(header::LINK, "<https://api.github.com/user/repos?page=2>; rel=\"next\"")], body).into_response();
            }
            body.into_response()
        }
    }));
    let (address, server) = serve_github(upstream).await?;
    storage.github_token = Some(Arc::new(crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(address)?));
    sqlx::query("INSERT INTO source_control_installations (id,integration_id,org_id,connected_by_user_id,external_id,provider_metadata,created_at) VALUES(gen_random_uuid(),'github','local','local','456','{}',now())")
        .execute(&fx.pool).await?;
    let router = crate::units::test_app(storage);
    let (status, inventory) = send(&router, Method::GET, "/web/github/repos?limit=2", None).await?;
    assert_eq!(status, StatusCode::OK, "{inventory}");
    assert_eq!(inventory["repos"][0]["id"], 2);
    assert_eq!(inventory["repos"][1]["id"], 1);
    let (status, error) = send(&router, Method::GET, "/web/github/repos", None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{error}");
    assert_eq!(error["error"], "github_rate_limited");
    assert_eq!(attempts.load(Ordering::SeqCst), 4);
    let retained = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM source_control_installations WHERE org_id='local' AND integration_id='github' AND external_id='456')").fetch_one(&fx.pool).await?;
    assert!(retained);
    server.abort();
    Ok(())
}

const CHECK_HEAD: &str = "b1c2d3e4f5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0";

async fn forge_check_runs(request: Request<Body>) -> axum::response::Response {
    if request.headers().get(header::AUTHORIZATION).is_none_or(|value| value != "Bearer fixture-token") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let path = format!("/repos/octo/repo/commits/{CHECK_HEAD}/check-runs");
    match (request.uri().path(), request.uri().query()) {
        ("/repos/octo/repo/pulls/9", None) => Json(json!({"number":9,"title":"Check both pages","head":{"sha":CHECK_HEAD}})).into_response(),
        (path_value, Some("per_page=100&page=1")) if path_value == path => (
            [(header::LINK, "<https://api.github.com/ignore-this-address>; rel=\"next\"")],
            Json(json!({"check_runs":[{"id":71,"name":"unit","head_sha":CHECK_HEAD,"status":"completed","conclusion":"success"}]})),
        ).into_response(),
        (path_value, Some("per_page=100&page=2")) if path_value == path => Json(json!({
            "check_runs":[{"id":72,"name":"package","head_sha":CHECK_HEAD,"status":"queued","conclusion":null}]
        })).into_response(),
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn bind_check_repository(pool: &sqlx::PgPool) -> sqlx::Result<String> {
    sqlx::query_scalar("WITH installation AS (
      INSERT INTO source_control_installations (id,integration_id,org_id,connected_by_user_id,external_id,provider_metadata,created_at)
      VALUES(gen_random_uuid(),'github','local','local','456','{}',now()) RETURNING id
    ), repo AS (
      INSERT INTO source_control_repositories (id,installation_id,external_id,slug,provider_metadata,created_at,updated_at)
      SELECT gen_random_uuid(),id::text,'789','octo/repo','{}',now(),now() FROM installation RETURNING id
    ), connection AS (
      INSERT INTO factory_project_source_control_connections (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at)
      SELECT gen_random_uuid(),'00000000-0000-4000-8000-000000000001','github',id::text,'local',now() FROM installation RETURNING id
    ) INSERT INTO factory_project_repositories (id,connection_id,repository_id,created_at,updated_at)
      SELECT gen_random_uuid(),connection.id::text,repo.id::text,now(),now() FROM connection CROSS JOIN repo RETURNING id::text")
      .fetch_one(pool).await
}

#[tokio::test]
async fn github_project_pull_reads_paginated_checks_for_the_live_head_in_its_linked_repository() -> TestResult {
    let fx = fixture().await?;
    let id = bind_check_repository(&fx.pool).await?;
    let (address, server) = serve_github(Router::new().fallback(forge_check_runs)).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.github_token = Some(Arc::new(crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(address)?));
    let router = crate::units::test_app(storage);
    let path = format!("/web/github/projects/{id}/prs/9?include=checkRuns");
    let (status, _, bytes) = raw_project(&router, Method::GET, &path, Some(V1_PROJECT), None).await?;
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["checkRuns"], json!([
        {"id":71,"name":"unit","status":"completed","conclusion":"success"},
        {"id":72,"name":"package","status":"queued","conclusion":null}
    ]));
    let (status, _) = send(&router, Method::GET, &format!("/web/github/projects/{}/prs/9?include=checkRuns", uuid::Uuid::new_v4()), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    server.abort();
    Ok(())
}

#[tokio::test]
async fn github_read_routes_return_safe_local_state_without_configured_credentials() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, body) = send(&router, Method::GET, "/web/github/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(body["connected"], false);
    assert_eq!(body["installations"], json!([]));
    assert_eq!(body["reason"], "missing_config");

    let (status, body) = send(&router, Method::GET, "/web/github/repos", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"repos": []}));

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/web/github/repos")
        .header(axum::http::header::HOST, "example.com")
        .body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 64 * 1024).await?)?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["error"], "unauthorized");
    Ok(())
}

#[tokio::test]
async fn github_status_read_never_creates_installation_schema() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE IF EXISTS public.source_control_installations")
        .execute(&fx.pool)
        .await?;
    let router = router_for(&fx).await?;
    let mut configured = crate::units::agent_controller::test_support::storage_at(&fx.url);
    configured.pool = fx.pool.clone();
    configured.github_configured = true;
    let configured_router = crate::units::test_app(configured);

    let (status, body) = send(&router, Method::GET, "/web/github/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reason"], "missing_config");
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.source_control_installations') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(!table_exists);

    let (status, _) = send(&configured_router, Method::GET, "/web/github/status", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let table_exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.source_control_installations') IS NOT NULL")
            .fetch_one(&fx.pool)
            .await?;
    assert!(!table_exists);
    Ok(())
}

#[tokio::test]
async fn github_status_startup_migration_is_idempotent_and_preserves_installations() -> TestResult {
    let fx = fixture().await?;
    sqlx::query("DROP TABLE IF EXISTS public.source_control_installations")
        .execute(&fx.pool)
        .await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    sqlx::query("DROP TABLE IF EXISTS public.source_control_installations")
        .execute(&fx.pool)
        .await?;
    sqlx::query("CREATE TABLE source_control_installations (id uuid PRIMARY KEY, integration_id text NOT NULL, org_id text NOT NULL, connected_by_user_id text NOT NULL, external_id text NOT NULL, account_name text NULL, account_type text NULL, provider_metadata jsonb NOT NULL, created_at timestamptz NOT NULL)")
        .execute(&fx.pool)
        .await?;
    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    sqlx::query("INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) VALUES (gen_random_uuid(), 'github', 'local', 'local', '987654', 'fixture-org', 'Organization', '{}'::jsonb, now())")
        .execute(&fx.pool)
        .await?;

    crate::units::status_voice::ensure_schema(&fx.pool).await?;
    let stored: (String, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT external_id, account_name, account_type FROM source_control_installations WHERE integration_id = 'github' AND org_id = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        stored,
        (
            "987654".to_owned(),
            Some("fixture-org".to_owned()),
            Some("Organization".to_owned())
        )
    );
    let unique_index: bool = sqlx::query_scalar(
        "SELECT to_regclass('public.source_control_installations_integration_org_external_unique') IS NOT NULL",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(unique_index);
    Ok(())
}
#[tokio::test]
async fn github_pat_test_uses_current_credential_without_falling_back_after_revocation() -> TestResult {
    let fx = fixture().await?;
    let upstream = Router::new().route("/user", axum::routing::get(|headers: HeaderMap| async move {
        if headers.get(header::AUTHORIZATION).is_some_and(|value| value == "Bearer synthetic-reviewer") {
            Ok(Json(json!({"id":29,"login":"fixture"})))
        } else {
            Err(StatusCode::UNAUTHORIZED)
        }
    }));
    let (address, server) = serve_github(upstream).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.github_token = Some(Arc::new(crate::units::github_collaborator::GithubTokenAuth::loopback_fixture(address)?));
    let router = crate::units::test_app(storage);
    let path = "/web/github/pat/test?kind=reviewer";
    assert_eq!(send(&router, Method::POST, path, None).await?, (StatusCode::NOT_FOUND, json!({"connected":false})));
    for (token, expected) in [("synthetic-reviewer", StatusCode::OK), ("synthetic-replacement", StatusCode::BAD_GATEWAY)] {
        let (status, _) = send(&router, Method::POST, "/web/github/pat", Some(json!({"kind":"reviewer","token":token}))).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(send(&router, Method::POST, path, None).await?, (expected, json!({"connected":expected == StatusCode::OK})));
    }
    assert_eq!(send(&router, Method::DELETE, "/web/github/pat?kind=reviewer", None).await?.0, StatusCode::OK);
    assert_eq!(send(&router, Method::POST, path, None).await?, (StatusCode::NOT_FOUND, json!({"connected":false})));
    server.abort();
    Ok(())
}

#[tokio::test]
async fn github_pat_routes_store_only_synthetic_secret_and_delete_one_kind() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let synthetic_default = "synthetic-test-token-not-a-credential";
    let synthetic_reviewer = "synthetic-reviewer-token-not-a-credential";

    let (status, body) = send(&router, Method::GET, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": false})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/github/pat",
        Some(json!({"kind": "unexpected", "token": synthetic_default})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "kind must be 'default' or 'reviewer'");

    let (status, body) = send(&router, Method::GET, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": false})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/github/pat",
        Some(json!({"token": synthetic_default})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": true, "reviewerConfigured": false})
    );

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/github/pat",
        Some(json!({"kind": "reviewer", "token": synthetic_reviewer})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": true, "reviewerConfigured": true})
    );

    let (status, body) = send(&router, Method::GET, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": true, "reviewerConfigured": true})
    );
    assert!(body.get("token").is_none());

    let stored_config: String = sqlx::query_scalar(
        "SELECT config::text FROM integration_settings WHERE integration_id='github' AND org_id='local' AND user_id='__github_org_settings__'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert!(!stored_config.contains(synthetic_default));
    assert!(!stored_config.contains(synthetic_reviewer));

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/github/pat?kind=default",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": true})
    );

    let (status, body) = send(&router, Method::DELETE, "/web/github/pat", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": true})
    );

    let (status, body) = send(
        &router,
        Method::DELETE,
        "/web/github/pat?kind=reviewer",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"configured": false, "reviewerConfigured": false})
    );
    Ok(())
}

#[tokio::test]
async fn github_oauth_connect_and_callback_are_local_redirects_without_credentials() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, body) = raw(&router, Method::GET, "/auth/github/connect", None).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(body.is_empty());
    assert_eq!(
        headers
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/?github=error")
    );

    let (status, headers, body) = raw(&router, Method::GET, "/auth/github/callback", None).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert!(body.is_empty());
    assert_eq!(
        headers
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/?github=error")
    );

    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/auth/github/connect")
        .header("origin", "http://localhost")
        .header(axum::http::header::HOST, "localhost")
        .header("sec-fetch-site", "cross-site")
        .body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 64 * 1024).await?)?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["reason"], "cross_site_request");
    Ok(())
}
