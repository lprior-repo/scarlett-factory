#![forbid(unsafe_code)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, HttpBody as _};
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router, middleware};
use cookie::{Cookie, CookieJar, Key, SameSite};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use uuid::Uuid;

mod postgres;
mod sessions;

pub use postgres::PostgresCliSessions;

pub const SESSION_COOKIE_NAME: &str = "__scarlett_session";
pub const DEV_TOKEN_PREFIX: &str = "scarlett_dev_";
pub const DIAGNOSTICS_TIMEOUT: Duration = Duration::from_secs(25);
pub const SESSION_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

const COOKIE_KEY_INFO: &[u8] = b"run-api-cookie-v1";
const DEV_TOKEN_COMPARE_KEY: &[u8] = b"run-api-dev-token-compare-key";
const MIN_SESSION_SECRET_BYTES: usize = 32;
const MAX_LOGIN_BODY_BYTES: usize = 64 * 1024;
const MAX_RESPONSE_BODY_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerMode {
    Normal,
    Install,
}

impl ServerMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Install => "install",
        }
    }
}

pub type AccessFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait SpaRoot: Send + Sync + 'static {
    fn render<'a>(&'a self, headers: &'a HeaderMap) -> AccessFuture<'a, Response>;
}

#[derive(Clone)]
pub struct AccessConfig {
    pub methods: Vec<AuthMethod>,
    pub dev_token: Option<String>,
    pub session_secret: Option<Vec<u8>>,
    pub secure_cookie: bool,
    pub mode: ServerMode,
    pub openapi_json: Arc<Value>,
    pub version: Arc<str>,
    pub spa_root: Arc<dyn SpaRoot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliSession {
    pub id: Uuid,
    pub login: String,
    pub provider: AuthMethod,
    pub user_agent: String,
    pub created_at: Timestamp,
    pub last_seen_at: Timestamp,
    pub expires_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionStoreError {
    Unavailable,
    NotImplemented { slice: &'static str },
}

pub trait CliSessionStore: Send + Sync + 'static {
    fn active_sessions<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        now: Timestamp,
    ) -> AccessFuture<'a, Result<Vec<CliSession>, SessionStoreError>>;

    fn revoke<'a>(
        &'a self,
        identity: &'a AccessIdentity,
        id: Uuid,
        now: Timestamp,
    ) -> AccessFuture<'a, Result<bool, SessionStoreError>>;
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Pass,
    Warning,
    Error,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CheckDetail {
    pub text: String,
    pub warn: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DiagnosticsCheck {
    pub name: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<CheckDetail>,
    pub remediation: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DiagnosticsSection {
    pub title: String,
    pub checks: Vec<DiagnosticsCheck>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DiagnosticsReport {
    pub version: String,
    pub sections: Vec<DiagnosticsSection>,
}

pub trait DiagnosticsProvider: Send + Sync + 'static {
    fn run(&self) -> AccessFuture<'_, DiagnosticsReport>;
}

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;
}

#[derive(Debug)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccessIdentity {
    pub issuer: String,
    pub subject: String,
}

impl AccessIdentity {
    pub fn new(issuer: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            subject: subject.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessPrincipal {
    pub identity: AccessIdentity,
    pub login: String,
    pub auth_method: AuthMethod,
    pub name: String,
    pub email: String,
    pub avatar_url: String,
    pub user_url: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    Github,
    DevToken,
    Local,
}

impl AuthMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::DevToken => concat!("dev", "-token"),
            Self::Local => "local",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthError {
    Missing,
    Invalid,
    Expired,
    Revoked,
    Store,
    ProfileMissing,
}

pub trait CredentialResolver: Send + Sync + 'static {
    fn resolve<'a>(
        &'a self,
        request: &'a Request,
    ) -> AccessFuture<'a, Result<AccessPrincipal, AuthError>>;
}

pub struct AccessState {
    pub config: AccessConfig,
    pub credentials: Arc<dyn CredentialResolver>,
    pub cli_sessions: Arc<dyn CliSessionStore>,
    pub diagnostics: Arc<dyn DiagnosticsProvider>,
    pub clock: Arc<dyn Clock>,
    cookie_key: Option<Key>,
    session_secret_configured: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RouteMetadata {
    pub operation_id: &'static str,
    pub method: Method,
    pub path: &'static str,
    pub public: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenApiError {
    #[error("invalid embedded Scarlett OpenAPI JSON: {0}")]
    Invalid(serde_json::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum AccessInitError {
    #[error(transparent)]
    OpenApi(#[from] OpenApiError),
    #[error(transparent)]
    SessionKey(#[from] SessionKeyError),
}

pub fn pinned_openapi_json() -> Result<Value, OpenApiError> {
    serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/run-api-api.json")))
        .map_err(OpenApiError::Invalid)
}

pub const ROUTES: [RouteMetadata; 11] = [
    RouteMetadata {
        operation_id: "getRoot",
        method: Method::GET,
        path: "/",
        public: true,
    },
    RouteMetadata {
        operation_id: "getHealth",
        method: Method::GET,
        path: "/health",
        public: true,
    },
    RouteMetadata {
        operation_id: "getApiHealth",
        method: Method::GET,
        path: "/api/v1/health",
        public: true,
    },
    RouteMetadata {
        operation_id: "runDiagnostics",
        method: Method::POST,
        path: "/api/v1/health/diagnostics",
        public: false,
    },
    RouteMetadata {
        operation_id: "getOpenApiSpec",
        method: Method::GET,
        path: "/api/v1/openapi.json",
        public: true,
    },
    RouteMetadata {
        operation_id: "getUser",
        method: Method::GET,
        path: "/api/v1/user",
        public: false,
    },
    RouteMetadata {
        operation_id: "getAuthConfig",
        method: Method::GET,
        path: "/api/v1/auth/config",
        public: true,
    },
    RouteMetadata {
        operation_id: "getAuthMe",
        method: Method::GET,
        path: "/api/v1/auth/me",
        public: false,
    },
    RouteMetadata {
        operation_id: "listAuthSessions",
        method: Method::GET,
        path: "/api/v1/auth/sessions",
        public: false,
    },
    RouteMetadata {
        operation_id: "deleteAuthSession",
        method: Method::DELETE,
        path: "/api/v1/auth/sessions/{id}",
        public: false,
    },
    RouteMetadata {
        operation_id: "loginDevToken",
        method: Method::POST,
        path: "/auth/login/dev-token",
        public: true,
    },
];

impl AccessState {
    pub fn new(
        config: AccessConfig,
        credentials: Arc<dyn CredentialResolver>,
        cli_sessions: Arc<dyn CliSessionStore>,
        diagnostics: Arc<dyn DiagnosticsProvider>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, SessionKeyError> {
        let session_secret_configured = config
            .session_secret
            .as_deref()
            .is_some_and(|secret| !secret.is_empty() && secret.len() >= MIN_SESSION_SECRET_BYTES);
        let cookie_key = config
            .session_secret
            .as_deref()
            .filter(|_| session_secret_configured)
            .map(derive_cookie_key)
            .transpose()?;
        Ok(Self {
            config,
            credentials,
            cli_sessions,
            diagnostics,
            clock,
            cookie_key,
            session_secret_configured,
        })
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SessionKeyError {
    #[error("SESSION_SECRET must not be empty")]
    Empty,
    #[error("SESSION_SECRET must be at least 32 bytes")]
    TooShort,
}

pub fn derive_cookie_key(master: &[u8]) -> Result<Key, SessionKeyError> {
    if master.is_empty() {
        return Err(SessionKeyError::Empty);
    }
    if master.len() < MIN_SESSION_SECRET_BYTES {
        return Err(SessionKeyError::TooShort);
    }
    let hkdf = Hkdf::<Sha256>::new(None, master);
    let mut output = [0_u8; 64];
    hkdf.expand(COOKIE_KEY_INFO, &mut output)
        .map_err(|_| SessionKeyError::TooShort)?;
    Ok(Key::from(&output))
}

fn api_routes() -> Router<Arc<AccessState>> {
    Router::new()
        .route("/api/v1/health", get(api_health))
        .route("/api/v1/health/diagnostics", post(run_diagnostics))
        .route("/api/v1/openapi.json", get(openapi_spec))
        .route("/api/v1/user", get(user))
        .route("/api/v1/auth/config", get(auth_config))
        .route("/api/v1/auth/me", get(auth_me))
        .route("/api/v1/auth/sessions", get(list_auth_sessions))
        .route("/api/v1/auth/sessions/{id}", delete(delete_auth_session))
        .route("/auth/login/dev-token", post(login_dev_token))
        .layer(middleware::from_fn(request_id_layer))
}

/// The RunApi access routes that Scarlett does not already own.
///
/// `/` and `/health` are served by Scarlett's SPA fallback and health router
/// respectively; mounting them here would conflict on duplicate routes. Only
/// the `/api/v1/*` discovery/auth routes and the dev-token login are mounted
/// into the real application router through this function.
pub fn router(state: Arc<AccessState>) -> Router {
    Router::new()
        .route("/", get(root))
        .merge(api_routes())
        .with_state(state)
}

#[cfg(test)]
fn test_router(state: Arc<AccessState>) -> Router {
    router(state.clone()).merge(
        Router::new()
            .route("/health", get(health))
            .with_state(state),
    )
}

async fn request_id_layer(request: Request, next: middleware::Next) -> Response {
    let id = Uuid::new_v4().to_string();
    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert("x-request-id", value);
    }
    if response.status().as_u16() >= 400 && is_json(&response) {
        inject_request_id(response, &id).await
    } else {
        response
    }
}

fn is_json(response: &Response) -> bool {
    response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
}

async fn inject_request_id(response: Response, id: &str) -> Response {
    if response
        .body()
        .size_hint()
        .upper()
        .is_none_or(|size| size > MAX_RESPONSE_BODY_BYTES as u64)
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_RESPONSE_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => {
            parts.headers.remove(header::CONTENT_LENGTH);
            return Response::from_parts(parts, Body::empty());
        }
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    let Value::Object(object) = &mut value else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    if let Some(errors) = object.get_mut("errors").and_then(Value::as_array_mut) {
        for error in errors.iter_mut().filter_map(Value::as_object_mut) {
            error.insert("request_id".into(), json!(id));
        }
    }
    object.insert("request_id".into(), json!(id));
    let encoded = serde_json::to_vec(&value).unwrap_or(bytes.to_vec());
    if let Ok(length) = HeaderValue::from_str(&encoded.len().to_string()) {
        parts.headers.insert(header::CONTENT_LENGTH, length);
    }
    Response::from_parts(parts, Body::from(encoded))
}

fn api_error(status: StatusCode, detail: &str, code: Option<&str>) -> Response {
    let mut entry = json!({
        "status": status.as_u16().to_string(),
        "title": status.canonical_reason().unwrap_or("Unknown"),
        "detail": detail,
    });
    if let Some(code) = code {
        entry["code"] = json!(code);
    }
    (status, Json(json!({ "errors": [entry] }))).into_response()
}

fn session_cookie_present(headers: &HeaderMap) -> bool {
    parse_cookies(headers).get(SESSION_COOKIE_NAME).is_some()
}

async fn authenticate(state: &AccessState, request: Request) -> Result<AccessPrincipal, Response> {
    let headers = request.headers();
    if session_cookie_present(headers) {
        let session = state
            .cookie_key
            .as_ref()
            .and_then(|key| sessions::read_private_session(headers, key, state.now()));
        return session
            .map(|session| session.principal())
            .ok_or_else(|| AuthError::Expired.into_response());
    }
    state
        .credentials
        .resolve(&request)
        .await
        .map_err(|error| error.into_response())
}

pub fn root_json_requested(headers: &HeaderMap) -> bool {
    let accepts_html = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(crate::spa::explicitly_accepts_html);
    !accepts_html && crate::units::board_routes::explicitly_accepts_json(headers)
}

async fn root(State(state): State<Arc<AccessState>>, request: Request) -> Response {
    if !root_json_requested(request.headers()) {
        return state.config.spa_root.render(request.headers()).await;
    }
    Json(json!({ "urls": {
        "openapi_url": "/api/v1/openapi.json",
        "current_user_url": "/api/v1/user",
        "health_url": "/health",
    }}))
    .into_response()
}

pub fn health_body(mode: ServerMode) -> Value {
    json!({ "success": true, "status": "ok", "mode": mode.as_str() })
}

async fn health(State(state): State<Arc<AccessState>>) -> Response {
    Json(health_body(state.config.mode)).into_response()
}

async fn api_health() -> Response {
    Json(json!({ "status": "ok" })).into_response()
}

async fn openapi_spec(State(state): State<Arc<AccessState>>) -> Response {
    Json(state.config.openapi_json.as_ref().clone()).into_response()
}

async fn auth_config(State(state): State<Arc<AccessState>>) -> Response {
    let methods = state
        .config
        .methods
        .iter()
        .map(|method| method.as_str())
        .collect::<Vec<_>>();
    Json(json!({ "methods": methods })).into_response()
}

async fn user(State(state): State<Arc<AccessState>>, request: Request) -> Response {
    match authenticate(&state, request).await {
        Ok(principal) => Json(json!({ "login": principal.login })).into_response(),
        Err(response) => response,
    }
}

async fn auth_me(State(state): State<Arc<AccessState>>, request: Request) -> Response {
    let headers = request.headers().clone();
    let principal = match authenticate(&state, request).await {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let demo_mode = parse_cookies(&headers)
        .get("run-api-demo")
        .is_some_and(|cookie| cookie.value() == "1");
    Json(sessions::auth_me(&principal, demo_mode)).into_response()
}

async fn run_diagnostics(State(state): State<Arc<AccessState>>, request: Request) -> Response {
    if let Err(response) = authenticate(&state, request).await {
        return response;
    }
    match tokio::time::timeout(DIAGNOSTICS_TIMEOUT, state.diagnostics.run()).await {
        Ok(report) => Json(report).into_response(),
        Err(_) => api_error(
            StatusCode::GATEWAY_TIMEOUT,
            "Server diagnostics timed out.",
            Some("diagnostics_timeout"),
        ),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionEntry {
    id: String,
    kind: &'static str,
    current: bool,
    provider: &'static str,
    login: String,
    label: &'static str,
    user_agent: Option<String>,
    created_at: Timestamp,
    last_seen_at: Timestamp,
    expires_at: Timestamp,
    revocable: bool,
}

async fn list_auth_sessions(State(state): State<Arc<AccessState>>, request: Request) -> Response {
    let headers = request.headers().clone();
    let principal = match authenticate(&state, request).await {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    let now = state.now();
    let browser_session = state
        .cookie_key
        .as_ref()
        .and_then(|key| sessions::read_private_session(&headers, key, now));
    let mut sessions = Vec::new();
    if let Some(session) = browser_session {
        match session.browser_entry() {
            Ok(entry) => sessions.push(entry),
            Err(response) => return response,
        }
    }
    let cli = match state
        .cli_sessions
        .active_sessions(&principal.identity, now)
        .await
    {
        Ok(sessions) => sessions,
        Err(SessionStoreError::NotImplemented { slice }) => {
            return dependency_not_implemented("listAuthSessions", slice, &headers);
        }
        Err(SessionStoreError::Unavailable) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to list auth sessions.",
                None,
            );
        }
    };
    sessions.extend(cli.into_iter().map(session_entry));
    sessions.sort_by(|left, right| {
        right
            .current
            .cmp(&left.current)
            .then_with(|| right.last_seen_at.cmp(&left.last_seen_at))
    });
    Json(json!({ "sessions": sessions })).into_response()
}

fn session_entry(session: CliSession) -> SessionEntry {
    SessionEntry {
        id: format!("cli:{}", session.id),
        kind: "cli",
        current: false,
        provider: session.provider.as_str(),
        login: session.login,
        label: "Scarlett CLI",
        user_agent: Some(session.user_agent),
        created_at: session.created_at,
        last_seen_at: session.last_seen_at,
        expires_at: session.expires_at,
        revocable: true,
    }
}

fn dependency_not_implemented(
    operation: &'static str,
    slice: &'static str,
    headers: &HeaderMap,
) -> Response {
    super::super::contract::typed_not_implemented(
        &super::super::contract::Operation {
            family: super::super::contract::Family::RunApi,
            operation,
            method: "GET",
            path: "",
            slice,
            state: super::super::contract::State::Typed501,
            public: false,
            body_limit: 0,
        },
        headers,
    )
}

async fn delete_auth_session(
    State(state): State<Arc<AccessState>>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let principal = match authenticate(&state, request).await {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    if id == "browser:current" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Browser sessions cannot be revoked by this API version.",
            None,
        );
    }
    let Some(raw_id) = id.strip_prefix("cli:") else {
        return api_error(StatusCode::NOT_FOUND, "Auth session not found.", None);
    };
    let Ok(session_id) = Uuid::parse_str(raw_id) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "Malformed CLI auth session id.",
            None,
        );
    };
    match state
        .cli_sessions
        .revoke(&principal.identity, session_id, state.now())
        .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => api_error(StatusCode::NOT_FOUND, "Auth session not found.", None),
        Err(SessionStoreError::NotImplemented { slice }) => {
            dependency_not_implemented("deleteAuthSession", slice, &headers)
        }
        Err(SessionStoreError::Unavailable) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to revoke auth session.",
            None,
        ),
    }
}

#[derive(Deserialize)]
struct DevTokenLoginRequest {
    token: String,
}

async fn login_dev_token(State(state): State<Arc<AccessState>>, request: Request) -> Response {
    if !super::super::request_gate::local_request(&request) {
        return super::super::native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    if !state.session_secret_configured {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "SESSION_SECRET is not configured" })),
        )
            .into_response();
    }
    let payload = match login_payload(request).await {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    let Some(expected) = state.config.dev_token.as_deref() else {
        return JsonError::unauthorized();
    };
    if !valid_dev_token_format(&payload.token) || !dev_token_matches(&payload.token, expected) {
        return JsonError::unauthorized();
    }
    let Some(key) = &state.cookie_key else {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "error": "SESSION_SECRET is not configured" })),
        )
            .into_response();
    };
    let now = state.now();
    let session = match sessions::SessionCookie::dev(now) {
        Ok(session) => session,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to create authenticated session.",
                None,
            );
        }
    };
    let mut jar = CookieJar::new();
    let encoded = match serde_json::to_string(&session) {
        Ok(encoded) => encoded,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to create authenticated session.",
                None,
            );
        }
    };
    jar.private_mut(key).add(
        Cookie::build((SESSION_COOKIE_NAME, encoded))
            .path("/")
            .http_only(true)
            .same_site(SameSite::Lax)
            .secure(state.config.secure_cookie)
            .max_age(cookie::time::Duration::seconds(
                SESSION_LIFETIME.as_secs() as i64
            ))
            .build(),
    );
    let mut response = Json(json!({ "ok": true })).into_response();
    for cookie in jar.delta() {
        if let Ok(value) = HeaderValue::from_str(&cookie.encoded().to_string()) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

struct JsonError;

impl JsonError {
    fn unauthorized() -> Response {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "Unauthorized" })),
        )
            .into_response()
    }
}

async fn login_payload(request: Request) -> Result<DevTokenLoginRequest, Response> {
    if request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_none_or(|value| !value.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(JsonError::unauthorized());
    }
    let bytes = match axum::body::to_bytes(request.into_body(), MAX_LOGIN_BODY_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return Err(JsonError::unauthorized()),
    };
    serde_json::from_slice(&bytes).map_err(|_| JsonError::unauthorized())
}

pub fn valid_dev_token_format(token: &str) -> bool {
    let Some(hex) = token.strip_prefix(DEV_TOKEN_PREFIX) else {
        return false;
    };
    token.len() == DEV_TOKEN_PREFIX.len() + 64
        && hex.len() == 64
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn dev_token_matches(provided: &str, expected: &str) -> bool {
    type HmacSha256 = Hmac<Sha256>;
    let Ok(mut provided_mac) = HmacSha256::new_from_slice(DEV_TOKEN_COMPARE_KEY) else {
        return false;
    };
    provided_mac.update(provided.as_bytes());
    let provided_mac = provided_mac.finalize().into_bytes();
    let Ok(mut expected_mac) = HmacSha256::new_from_slice(DEV_TOKEN_COMPARE_KEY) else {
        return false;
    };
    expected_mac.update(expected.as_bytes());
    expected_mac.verify_slice(&provided_mac).is_ok()
}

fn parse_cookies(headers: &HeaderMap) -> CookieJar {
    let mut jar = CookieJar::new();
    for raw in headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for part in raw.split(';') {
            if let Ok(cookie) = Cookie::parse_encoded(part.trim().to_owned()) {
                jar.add_original(cookie.into_owned());
            }
        }
    }
    jar
}

#[cfg(test)]
#[path = "access-tests.rs"]
mod tests;
