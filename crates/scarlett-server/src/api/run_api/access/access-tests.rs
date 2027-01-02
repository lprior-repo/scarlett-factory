use std::sync::{Arc, Mutex};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use super::*;

const SECRET: &str = concat!("01234567890123456789", "012345678901");
const TOKEN: &str = concat!(
    "scarlett_dev_",
    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
);

fn identity() -> AccessIdentity {
    AccessIdentity::new("https://github.com", "12345")
}

fn principal() -> AccessPrincipal {
    AccessPrincipal {
        identity: identity(),
        login: "octocat".to_owned(),
        auth_method: AuthMethod::Github,
        name: "The Octocat".to_owned(),
        email: "octocat@example.com".to_owned(),
        avatar_url: "https://example.com/avatar.png".to_owned(),
        user_url: "https://github.com/octocat".to_owned(),
    }
}

struct FakeCredentials(Result<AccessPrincipal, AuthError>);

impl CredentialResolver for FakeCredentials {
    fn resolve<'a>(
        &'a self,
        _request: &'a Request<Body>,
    ) -> AccessFuture<'a, Result<AccessPrincipal, AuthError>> {
        Box::pin(async move { self.0.clone() })
    }
}

#[derive(Default)]
struct FakeCliSessions {
    sessions: Mutex<Vec<(AccessIdentity, CliSession)>>,
    revoked: Mutex<Vec<(AccessIdentity, Uuid)>>,
    fail_list: bool,
    fail_revoke: bool,
}

impl FakeCliSessions {
    fn insert(&self, id: Uuid, last_seen_at: Timestamp) {
        self.sessions
            .lock()
            .unwrap_or_else(|error| panic!("{error}"))
            .push((
                identity(),
                CliSession {
                    id,
                    login: "octocat".to_owned(),
                    provider: AuthMethod::Github,
                    user_agent: "run-api-cli/test".to_owned(),
                    created_at: now(),
                    last_seen_at,
                    expires_at: now()
                        .checked_add(jiff::SignedDuration::from_hours(24))
                        .unwrap_or_else(|error| panic!("{error}")),
                },
            ));
    }
}

impl CliSessionStore for FakeCliSessions {
    fn active_sessions<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        _now: Timestamp,
    ) -> AccessFuture<'a, Result<Vec<CliSession>, SessionStoreError>> {
        Box::pin(async move {
            if self.fail_list {
                Err(SessionStoreError::Unavailable)
            } else {
                Ok(self
                    .sessions
                    .lock()
                    .unwrap_or_else(|error| panic!("{error}"))
                    .iter()
                    .filter(|(owner, _)| owner == identity)
                    .map(|(_, session)| session.clone())
                    .collect())
            }
        })
    }

    fn revoke<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        id: Uuid,
        _now: Timestamp,
    ) -> AccessFuture<'a, Result<bool, SessionStoreError>> {
        Box::pin(async move {
            if self.fail_revoke {
                return Err(SessionStoreError::Unavailable);
            }
            self.revoked
                .lock()
                .unwrap_or_else(|error| panic!("{error}"))
                .push((identity.clone(), id));
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|error| panic!("{error}"));
            let previous = sessions.len();
            sessions.retain(|(owner, session)| owner != identity || session.id != id);
            Ok(previous != sessions.len())
        })
    }
}

struct MissingSessions;

impl CliSessionStore for MissingSessions {
    fn active_sessions<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _now: Timestamp,
    ) -> AccessFuture<'a, Result<Vec<CliSession>, SessionStoreError>> {
        Box::pin(async move { Err(SessionStoreError::NotImplemented { slice: "F2" }) })
    }

    fn revoke<'a>(
        &'a self,
        _identity: &'a AccessIdentity,
        _id: Uuid,
        _now: Timestamp,
    ) -> AccessFuture<'a, Result<bool, SessionStoreError>> {
        Box::pin(async move { Err(SessionStoreError::NotImplemented { slice: "F2" }) })
    }
}

struct FakeDiagnostics {
    pending: bool,
}

impl DiagnosticsProvider for FakeDiagnostics {
    fn run(&self) -> AccessFuture<'_, DiagnosticsReport> {
        Box::pin(async move {
            if self.pending {
                std::future::pending::<()>().await;
            }
            DiagnosticsReport {
                version: "1".to_owned(),
                sections: vec![DiagnosticsSection {
                    title: "Server".to_owned(),
                    checks: vec![DiagnosticsCheck {
                        name: "storage".to_owned(),
                        status: CheckStatus::Pass,
                        summary: "Storage is available".to_owned(),
                        details: Vec::new(),
                        remediation: None,
                    }],
                }],
            }
        })
    }
}

struct FixedClock(Timestamp);

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        self.0
    }
}

struct FakeSpa;

impl SpaRoot for FakeSpa {
    fn render<'a>(&'a self, _headers: &'a HeaderMap) -> AccessFuture<'a, Response> {
        Box::pin(async move {
            ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], "spa").into_response()
        })
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap_or_else(|error| panic!("{error}"))
}

fn app_with(
    credentials: Arc<dyn CredentialResolver>,
    cli_sessions: Arc<dyn CliSessionStore>,
    diagnostics: Arc<dyn DiagnosticsProvider>,
    secret: Option<String>,
) -> Router {
    let state = AccessState::new(
        AccessConfig {
            methods: vec![AuthMethod::DevToken, AuthMethod::Github],
            dev_token: Some(TOKEN.to_owned()),
            session_secret: secret.map(String::into_bytes),
            secure_cookie: false,
            mode: ServerMode::Normal,
            openapi_json: Arc::new(pinned_openapi_json().unwrap_or_else(|error| panic!("{error}"))),
            version: Arc::from("test"),
            spa_root: Arc::new(FakeSpa),
        },
        credentials,
        cli_sessions,
        diagnostics,
        Arc::new(FixedClock(now())),
    )
    .unwrap_or_else(|error| panic!("{error}"));
    test_router(Arc::new(state))
}

fn app() -> Router {
    app_with(
        Arc::new(FakeCredentials(Ok(principal()))),
        Arc::new(FakeCliSessions::default()),
        Arc::new(FakeDiagnostics { pending: false }),
        Some(SECRET.to_owned()),
    )
}

fn request(method: Method, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:4111")
        .header(header::ORIGIN, "http://127.0.0.1:4111")
}

async fn send(app: Router, request: Request<Body>) -> (StatusCode, header::HeaderMap, Value) {
    let response = app
        .oneshot(request)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
        .await
        .unwrap_or_else(|error| panic!("{error}"));
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&bytes)))
    };
    (status, headers, body)
}

fn session_cookie(session: &sessions::SessionCookie) -> String {
    let key = derive_cookie_key(SECRET.as_bytes()).unwrap_or_else(|error| panic!("{error}"));
    let mut jar = CookieJar::new();
    jar.private_mut(&key).add(
        Cookie::build((
            SESSION_COOKIE_NAME,
            serde_json::to_string(session).unwrap_or_else(|error| panic!("{error}")),
        ))
        .path("/")
        .http_only(true)
        .build(),
    );
    jar.delta()
        .next()
        .unwrap_or_else(|| panic!("missing cookie"))
        .encoded()
        .to_string()
}

fn github_session() -> sessions::SessionCookie {
    let user = principal();
    sessions::SessionCookie {
        v: 2,
        login: user.login,
        auth_method: user.auth_method,
        identity: user.identity,
        name: user.name,
        email: user.email,
        avatar_url: user.avatar_url,
        user_url: user.user_url,
        iat: now().as_second(),
        exp: now()
            .checked_add(jiff::SignedDuration::from_hours(24))
            .unwrap_or_else(|error| panic!("{error}"))
            .as_second(),
    }
}

#[tokio::test]
async fn public_discovery_and_health_match_the_contract() {
    let (status, _, body) = send(
        app(),
        request(Method::GET, "/")
            .header(header::ACCEPT, "application/json")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["urls"]["openapi_url"], "/api/v1/openapi.json");

    let response = app()
        .oneshot(
            request(Method::GET, "/")
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );

    let (status, _, body) = send(
        app(),
        request(Method::GET, "/health").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"success": true, "status": "ok", "mode": "normal"})
    );

    let (status, _, body) = send(
        app(),
        request(Method::GET, "/api/v1/health")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"status": "ok"}));
}

#[tokio::test]
async fn embedded_openapi_contains_every_owned_operation() {
    let spec = pinned_openapi_json().unwrap_or_else(|error| panic!("{error}"));
    for route in ROUTES {
        let operation = &spec["paths"][route.path][route.method.as_str().to_lowercase()];
        assert_eq!(
            operation["operationId"], route.operation_id,
            "{}",
            route.path
        );
    }
    let (status, _, body) = send(
        app(),
        request(Method::GET, "/api/v1/openapi.json")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, spec);
}

#[tokio::test]
async fn auth_config_and_missing_authentication_are_visible() {
    let (status, _, body) = send(
        app(),
        request(Method::GET, "/api/v1/auth/config")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"methods": ["dev-token", "github"]}));

    let (status, headers, body) = send(
        app_with(
            Arc::new(FakeCredentials(Err(AuthError::Missing))),
            Arc::new(FakeCliSessions::default()),
            Arc::new(FakeDiagnostics { pending: false }),
            Some(SECRET.to_owned()),
        ),
        request(Method::GET, "/api/v1/user")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["errors"][0]["status"], "401");
    let id = headers["x-request-id"].to_str().unwrap();
    assert_eq!(body["request_id"], id);
    assert_eq!(body["errors"][0]["request_id"], id);
}

#[tokio::test]
async fn dev_login_rejects_bad_tokens_and_mints_a_real_private_cookie() {
    for token in ["wrong", "scarlett_dev_zz"] {
        let (status, headers, body) = send(
            app(),
            request(Method::POST, "/auth/login/dev-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"token": token}).to_string()))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["error"], "Unauthorized");
        assert_eq!(
            body["request_id"],
            headers["x-request-id"].to_str().unwrap()
        );
        assert_eq!(body.as_object().unwrap().len(), 2);
    }

    let response = app()
        .oneshot(
            request(Method::POST, "/auth/login/dev-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"token": TOKEN}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let set_cookie = response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Path=/"));
    assert!(set_cookie.contains("Max-Age=2592000"));

    let pair = set_cookie.split(';').next().unwrap();
    let (status, _, body) = send(
        app(),
        request(Method::GET, "/api/v1/auth/me")
            .header(header::COOKIE, pair)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["user"]["login"], "dev");
    assert_eq!(body["provider"], "dev-token");
    assert_eq!(body["user"]["idpIssuer"], "run_api:dev");
}

#[tokio::test]
async fn production_session_store_reports_typed_f2_dependency() {
    let app = app_with(
        Arc::new(FakeCredentials(Ok(principal()))),
        Arc::new(MissingSessions),
        Arc::new(FakeDiagnostics { pending: false }),
        Some(SECRET.to_owned()),
    );
    let (status, _, body) = send(
        app.clone(),
        request(Method::GET, "/api/v1/auth/sessions")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["errors"][0]["meta"]["slice"], "F2");
    assert_eq!(body["errors"][0]["meta"]["operation"], "listAuthSessions");

    let id = Uuid::new_v4();
    let (status, _, body) = send(
        app,
        request(Method::DELETE, &format!("/api/v1/auth/sessions/cli:{id}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["errors"][0]["meta"]["slice"], "F2");
    assert_eq!(body["errors"][0]["meta"]["operation"], "deleteAuthSession");
}

#[tokio::test]
async fn dev_login_rejects_remote_origins() {
    let (status, _, body) = send(
        app(),
        Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/auth/login/dev-token")
            .header(header::HOST, "example.com")
            .header(header::ORIGIN, "https://example.com")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"token": TOKEN}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "unauthorized");
}

#[tokio::test]
async fn valid_login_without_session_secret_returns_conflict() {
    let (status, headers, body) = send(
        app_with(
            Arc::new(FakeCredentials(Err(AuthError::Missing))),
            Arc::new(FakeCliSessions::default()),
            Arc::new(FakeDiagnostics { pending: false }),
            None,
        ),
        request(Method::POST, "/auth/login/dev-token")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"token": TOKEN}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "SESSION_SECRET is not configured");
    assert_eq!(
        body["request_id"],
        headers["x-request-id"].to_str().unwrap()
    );
    assert_eq!(body.as_object().unwrap().len(), 2);
}

#[tokio::test]
async fn expired_and_tampered_cookies_do_not_authenticate() {
    let mut expired = github_session();
    expired.exp = now().as_second() - 1;
    let mut tampered = session_cookie(&github_session()).into_bytes();
    let index = tampered.len() / 2;
    tampered[index] = if tampered[index] == b'a' { b'b' } else { b'a' };
    let tampered = String::from_utf8(tampered).unwrap_or_else(|error| panic!("{error}"));
    for cookie in [session_cookie(&expired), tampered] {
        let (status, _, _) = send(
            app_with(
                Arc::new(FakeCredentials(Err(AuthError::Missing))),
                Arc::new(FakeCliSessions::default()),
                Arc::new(FakeDiagnostics { pending: false }),
                Some(SECRET.to_owned()),
            ),
            request(Method::GET, "/api/v1/auth/me")
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn expired_cookie_is_not_rescued_by_a_bearer_token() {
    let mut expired = github_session();
    expired.exp = now().as_second() - 1;
    let (status, _, body) = send(
        app_with(
            Arc::new(FakeCredentials(Ok(principal()))),
            Arc::new(FakeCliSessions::default()),
            Arc::new(FakeDiagnostics { pending: false }),
            Some(SECRET.to_owned()),
        ),
        request(Method::GET, "/api/v1/auth/me")
            .header(header::COOKIE, session_cookie(&expired))
            .header(header::AUTHORIZATION, "Bearer valid-cli-token")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["errors"][0]["code"], "access_token_expired");
}

#[tokio::test]
async fn short_session_secret_returns_conflict_instead_of_preventing_startup() {
    let (status, _, body) = send(
        app_with(
            Arc::new(FakeCredentials(Err(AuthError::Missing))),
            Arc::new(FakeCliSessions::default()),
            Arc::new(FakeDiagnostics { pending: false }),
            Some("short".to_owned()),
        ),
        request(Method::POST, "/auth/login/dev-token")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"token": TOKEN}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "SESSION_SECRET is not configured");
}

#[tokio::test]
async fn bearer_only_session_listing_has_no_browser_entry() {
    let (status, _, body) = send(
        app(),
        request(Method::GET, "/api/v1/auth/sessions")
            .header(header::AUTHORIZATION, "Bearer valid-cli-token")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"sessions": []}));
}

#[tokio::test]
async fn auth_me_and_user_return_the_authenticated_identity() {
    let cookie = session_cookie(&github_session());
    let (status, _, body) = send(
        app_with(
            Arc::new(FakeCredentials(Err(AuthError::Missing))),
            Arc::new(FakeCliSessions::default()),
            Arc::new(FakeDiagnostics { pending: false }),
            Some(SECRET.to_owned()),
        ),
        request(Method::GET, "/api/v1/auth/me")
            .header(header::COOKIE, &cookie)
            .header(header::COOKIE, "run-api-demo=1")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["user"]["login"], "octocat");
    assert_eq!(body["user"]["name"], "The Octocat");
    assert_eq!(body["user"]["idpSubject"], "12345");
    assert_eq!(body["demoMode"], true);

    let (status, _, body) = send(
        app(),
        request(Method::GET, "/api/v1/user")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["login"], "octocat");
}

#[tokio::test]
async fn unified_sessions_include_browser_and_active_cli_sessions() {
    let id = Uuid::new_v4();
    let cli = Arc::new(FakeCliSessions::default());
    cli.insert(id, now());
    let (status, _, body) = send(
        app_with(
            Arc::new(FakeCredentials(Err(AuthError::Missing))),
            cli,
            Arc::new(FakeDiagnostics { pending: false }),
            Some(SECRET.to_owned()),
        ),
        request(Method::GET, "/api/v1/auth/sessions")
            .header(header::COOKIE, session_cookie(&github_session()))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sessions = body["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0]["id"], "browser:current");
    assert_eq!(sessions[0]["current"], true);
    assert_eq!(sessions[0]["revocable"], false);
    assert_eq!(sessions[1]["id"], json!(format!("cli:{id}")));
    assert_eq!(sessions[1]["userAgent"], "run-api-cli/test");
}

#[tokio::test]
async fn session_removal_enforces_scope_and_identity() {
    let id = Uuid::new_v4();
    let cli = Arc::new(FakeCliSessions::default());
    cli.insert(id, now());
    let app = app_with(
        Arc::new(FakeCredentials(Ok(principal()))),
        cli.clone(),
        Arc::new(FakeDiagnostics { pending: false }),
        Some(SECRET.to_owned()),
    );
    let (status, _, _) = send(
        app.clone(),
        request(Method::DELETE, "/api/v1/auth/sessions/browser:current")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = send(
        app.clone(),
        request(Method::DELETE, "/api/v1/auth/sessions/other")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        app.clone(),
        request(Method::DELETE, "/api/v1/auth/sessions/cli:not-a-uuid")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, body) = send(
        app.clone(),
        request(Method::DELETE, &format!("/api/v1/auth/sessions/cli:{id}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);
    let (status, _, _) = send(
        app,
        request(Method::DELETE, &format!("/api/v1/auth/sessions/cli:{id}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(cli.revoked.lock().unwrap()[0].0, identity());
}

#[tokio::test]
async fn diagnostics_and_store_failures_are_not_hidden() {
    let (status, _, body) = send(
        app(),
        request(Method::POST, "/api/v1/health/diagnostics")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], "1");
    assert_eq!(body["sections"][0]["checks"][0]["name"], "storage");

    let cli = Arc::new(FakeCliSessions {
        fail_list: true,
        ..FakeCliSessions::default()
    });
    let (status, _, body) = send(
        app_with(
            Arc::new(FakeCredentials(Ok(principal()))),
            cli,
            Arc::new(FakeDiagnostics { pending: false }),
            Some(SECRET.to_owned()),
        ),
        request(Method::GET, "/api/v1/auth/sessions")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["errors"][0]["detail"], "Failed to list auth sessions.");
}

#[tokio::test]
async fn diagnostics_timeout_uses_gateway_timeout_code() {
    let app = app_with(
        Arc::new(FakeCredentials(Ok(principal()))),
        Arc::new(FakeCliSessions::default()),
        Arc::new(FakeDiagnostics { pending: true }),
        Some(SECRET.to_owned()),
    );
    tokio::time::pause();
    let task = tokio::spawn(send(
        app,
        request(Method::POST, "/api/v1/health/diagnostics")
            .body(Body::empty())
            .unwrap(),
    ));
    tokio::time::advance(DIAGNOSTICS_TIMEOUT).await;
    let (status, _, body) = task.await.unwrap();
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(body["errors"][0]["code"], "diagnostics_timeout");
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn mounted_session_listing_and_revocation_use_persistent_identity_scope() -> Result<(), Box<dyn std::error::Error>> {
    let lab = crate::fresh_schema::tests::Lab::open("auth_sessions_http").await?
        .ok_or("disposable database required")?;
    let own = Uuid::new_v4();
    let foreign = Uuid::new_v4();
    for (id, subject, hash) in [(own, "12345", vec![1_u8; 32]), (foreign, "other", vec![2_u8; 32])] {
        sqlx::query("INSERT INTO scarlett_auth_sessions (id, token_hash, issuer, subject, login, provider, user_agent, created_at, last_seen_at, expires_at) VALUES ($1,$2,'https://github.com',$3,'octocat','github','test',to_timestamp(1800000000),to_timestamp(1800000000),to_timestamp(1800100000))")
            .bind(id).bind(hash).bind(subject).execute(&lab.pool).await?;
    }
    let app = app_with(
        Arc::new(FakeCredentials(Ok(principal()))),
        Arc::new(PostgresCliSessions::new(lab.pool.clone())),
        Arc::new(FakeDiagnostics { pending: false }),
        Some(SECRET.to_owned()),
    );
    let (status, _, body) = send(app.clone(), request(Method::GET, "/api/v1/auth/sessions").body(Body::empty())?).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sessions"].as_array().ok_or("missing sessions")?.len(), 1);
    assert_eq!(body["sessions"][0]["id"], format!("cli:{own}"));
    let (status, _, _) = send(app.clone(), request(Method::DELETE, &format!("/api/v1/auth/sessions/cli:{foreign}")).body(Body::empty())?).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(app.clone(), request(Method::DELETE, &format!("/api/v1/auth/sessions/cli:{own}")).body(Body::empty())?).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, body) = send(app, request(Method::GET, "/api/v1/auth/sessions").body(Body::empty())?).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sessions"], json!([]));
    let foreign_active: bool = sqlx::query_scalar("SELECT revoked_at IS NULL FROM scarlett_auth_sessions WHERE id=$1")
        .bind(foreign).fetch_one(&lab.pool).await?;
    assert!(foreign_active);
    lab.finish().await?;
    Ok(())
}

#[test]
fn session_key_and_dev_token_validation_are_strict() {
    assert_eq!(derive_cookie_key(b""), Err(SessionKeyError::Empty));
    assert_eq!(derive_cookie_key(b"short"), Err(SessionKeyError::TooShort));
    assert!(valid_dev_token_format(TOKEN));
    assert!(!valid_dev_token_format(&TOKEN.to_uppercase()));
    assert!(dev_token_matches(TOKEN, TOKEN));
    assert!(!dev_token_matches(TOKEN, &TOKEN.replace('0', "1")));
}
