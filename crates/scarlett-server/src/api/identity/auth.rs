use std::borrow::Cow;

use axum::Extension;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, request::Parts};
use axum::http::header::LOCATION;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::{ProjectReads, local_mutation_request, native_json};

#[path = "browser-login.rs"]
mod login;
#[cfg(test)]
pub(super) use login::Policy as BrowserLoginPolicy;
#[path = "browser-sso.rs"]
mod sso;
#[cfg(test)]
#[path = "browser-login-tests.rs"]
mod login_tests;

#[path = "../http/system-identity.rs"]
pub(super) mod ma19_system;

const PERMISSION_PATTERN_NAMES: &[&str] = &[
    "*",
    "*:create",
    "*:delete",
    "*:execute",
    "*:publish",
    "*:read",
    "*:share",
    "*:write",
    "a2a:*",
    "agent-builder:*",
    "agent-controller:*",
    "agents:*",
    "auth:*",
    "background-tasks:*",
    "channels:*",
    "datasets:*",
    "embedders:*",
    "experiments:*",
    "infrastructure:*",
    "knowledge:*",
    "logs:*",
    "mcp:*",
    "memory:*",
    "observability:*",
    "processor-providers:*",
    "processors:*",
    "schedules:*",
    "scores:*",
    "stored-agents:*",
    "stored-mcp-clients:*",
    "stored-prompt-blocks:*",
    "stored-scorers:*",
    "stored-skills:*",
    "stored-workflows:*",
    "stored-workspaces:*",
    "system:*",
    "tool-providers:*",
    "tools:*",
    "vector:*",
    "vectors:*",
    "workflows:*",
    "workspaces:*",
    "a2a:read",
    "a2a:write",
    "agent-builder:execute",
    "agent-builder:read",
    "agent-builder:write",
    "agent-controller:execute",
    "agent-controller:read",
    "agents:create",
    "agents:delete",
    "agents:execute",
    "agents:read",
    "agents:write",
    "auth:read",
    "background-tasks:execute",
    "background-tasks:read",
    "channels:read",
    "channels:write",
    "datasets:delete",
    "datasets:execute",
    "datasets:read",
    "datasets:write",
    "embedders:read",
    "experiments:delete",
    "experiments:read",
    "infrastructure:read",
    "knowledge:read",
    "logs:read",
    "mcp:execute",
    "mcp:read",
    "mcp:write",
    "memory:delete",
    "memory:execute",
    "memory:read",
    "memory:write",
    "observability:delete",
    "observability:read",
    "observability:write",
    "processor-providers:read",
    "processors:execute",
    "processors:read",
    "schedules:delete",
    "schedules:execute",
    "schedules:read",
    "schedules:write",
    "scores:read",
    "scores:write",
    "stored-agents:delete",
    "stored-agents:publish",
    "stored-agents:read",
    "stored-agents:write",
    "stored-mcp-clients:delete",
    "stored-mcp-clients:publish",
    "stored-mcp-clients:read",
    "stored-mcp-clients:write",
    "stored-prompt-blocks:delete",
    "stored-prompt-blocks:publish",
    "stored-prompt-blocks:read",
    "stored-prompt-blocks:write",
    "stored-scorers:delete",
    "stored-scorers:publish",
    "stored-scorers:read",
    "stored-scorers:write",
    "stored-skills:delete",
    "stored-skills:publish",
    "stored-skills:read",
    "stored-skills:write",
    "stored-workflows:read",
    "stored-workflows:write",
    "stored-workspaces:delete",
    "stored-workspaces:read",
    "stored-workspaces:write",
    "system:read",
    "tool-providers:delete",
    "tool-providers:read",
    "tool-providers:write",
    "tools:execute",
    "tools:read",
    "vector:delete",
    "vector:execute",
    "vector:read",
    "vector:write",
    "vectors:read",
    "workflows:delete",
    "workflows:execute",
    "workflows:read",
    "workflows:write",
    "workspaces:delete",
    "workspaces:read",
    "workspaces:write",
    "stored:*",
    "stored:read",
    "stored:write",
    "stored:delete",
    "stored-agents:share",
    "stored-skills:share",
];

fn malformed_json(message: &str, headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{"field": "body", "message": message}]
        }),
        headers,
    )
}

pub(super) const BODY_LIMIT: usize = 1_048_576;

fn decode_json_body(
    headers: &axum::http::HeaderMap,
    bytes: &[u8],
) -> Result<Option<serde_json::Value>, serde_json::Error> {
    let is_json = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if !is_json || bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice(bytes).map(Some)
}

pub(super) fn parse_json_body(
    headers: &axum::http::HeaderMap,
    bytes: &[u8],
) -> Result<Option<serde_json::Value>, Response> {
    decode_json_body(headers, bytes).map_err(|error| {
        let text = String::from_utf8_lossy(bytes);
        let message = scarlett_core::contracts::v8_json_diagnostic::json_parse_error(&text)
            .unwrap_or_else(|| error.to_string());
        malformed_json(&message, headers)
    })
}

fn parse_credentials_body(
    headers: &axum::http::HeaderMap,
    bytes: &[u8],
) -> Result<Option<serde_json::Value>, Response> {
    decode_json_body(headers, bytes).map_err(|error| {
        let message = format!(
            "Invalid JSON at line {} column {}",
            error.line(),
            error.column()
        );
        malformed_json(&message, headers)
    })
}

pub(super) fn received_type(value: Option<&serde_json::Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(serde_json::Value::Null) => "null",
        Some(serde_json::Value::Bool(_)) => "boolean",
        Some(serde_json::Value::Number(_)) => "number",
        Some(serde_json::Value::String(_)) => "string",
        Some(serde_json::Value::Array(_)) => "array",
        Some(serde_json::Value::Object(_)) => "object",
    }
}

pub(super) fn root_object_error(headers: &axum::http::HeaderMap, received: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": "root",
                "message": format!("Invalid input: expected object, received {received}")
            }]
        }),
        headers,
    )
}

pub(super) fn payload_too_large(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"error": "Request body too large"}),
        headers,
    )
}

fn credentials_issues(value: Option<&serde_json::Value>, sign_up: bool) -> Vec<serde_json::Value> {
    let Some(object) = value.and_then(serde_json::Value::as_object) else {
        return vec![json!({
            "field": "root",
            "message": format!("Invalid input: expected object, received {}", received_type(value))
        })];
    };
    let mut issues = Vec::with_capacity(3);
    match object.get("email") {
        Some(serde_json::Value::String(email)) => {
            static EMAIL_PATTERN: std::sync::LazyLock<Result<regex::Regex, regex::Error>> =
                std::sync::LazyLock::new(|| {
                    regex::Regex::new(
                        r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$",
                    )
                });
            match EMAIL_PATTERN.as_ref() {
                Ok(pattern) if pattern.is_match(email) => {}
                _ => issues.push(json!({"field": "email", "message": "Invalid email address"})),
            }
        }
        value => issues.push(json!({
            "field": "email",
            "message": format!("Invalid input: expected string, received {}", received_type(value))
        })),
    }
    match object.get("password") {
        Some(serde_json::Value::String(password)) if !password.is_empty() => {}
        Some(serde_json::Value::String(_)) => issues.push(json!({
            "field": "password",
            "message": "Too small: expected string to have >=1 characters"
        })),
        value => issues.push(json!({
            "field": "password",
            "message": format!("Invalid input: expected string, received {}", received_type(value))
        })),
    }
    if sign_up
        && let Some(value) = object.get("name")
        && !value.is_string()
    {
        issues.push(json!({
            "field": "name",
            "message": format!("Invalid input: expected string, received {}", received_type(Some(value)))
        }));
    }
    issues
}

fn validate_credentials_body(
    headers: &axum::http::HeaderMap,
    value: Option<&serde_json::Value>,
    sign_up: bool,
) -> Result<(), Response> {
    let issues = credentials_issues(value, sign_up);
    if issues.is_empty() {
        return Ok(());
    }
    Err(native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": issues}),
        headers,
    ))
}

pub(super) fn sign_in_configured(extensions: &axum::http::Extensions) -> bool {
    login::policy(extensions).enabled || sso::Provider::configured(extensions).is_some()
}

pub(super) async fn capabilities(request: Request) -> Response {
    let credentials = login::policy(request.extensions());
    let sso = sso::Provider::configured(request.extensions()).is_some();
    if credentials.enabled || sso {
        return native_json(StatusCode::OK, json!({"enabled":true,"login":{
            "credentials":credentials.enabled,"signUp":credentials.signup,"sso":sso
        }}), request.headers());
    }
    native_json(
        StatusCode::OK,
        json!({"enabled": false, "login": null}),
        request.headers(),
    )
}

pub(super) async fn current_user(request: Request) -> Response {
    if let Some(principal) = request.extensions().get::<crate::units::contract::ApiPrincipal>()
        && matches!(principal.kind(), crate::units::contract::PrincipalKind::Session { .. })
    {
        return native_json(StatusCode::OK, json!({"id":principal.user_id(),
            "organizationId":principal.org_id(),"projectIds":principal.projects()}), request.headers());
    }
    native_json(StatusCode::OK, serde_json::Value::Null, request.headers())
}
pub(super) async fn local_capabilities(request: Request) -> Response {
    if super::request_auth::resolve_request_auth(&request).is_err() {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"not found"}),
            request.headers(),
        );
    }
    deployer_current_user(request).await
}

pub(super) async fn deployer_current_user(request: Request) -> Response {
    if !super::request_gate::local_request(&request) {
        return native_json(
            StatusCode::OK,
            json!({
                "authenticated": false,
                "user": null,
                "provider": "local"
            }),
            request.headers(),
        );
    }
    native_json(
        StatusCode::OK,
        json!({
            "authenticated": true,
            "telemetryEnabled": false,
            "user": {
                "userId": "local",
                "name": "Local user",
                "organizationId": "local"
            },
            "provider": "local",
            "builderAccess": {
                "canWriteAgents": true,
                "canWriteSkills": true,
                "canUseFavorites": true,
                "canReadInfrastructure": true
            }
        }),
        request.headers(),
    )
}

pub(super) async fn github_connect(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    let headers = &parts.headers;
    let site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok());
    let gate = headers.get(axum::http::header::ORIGIN).is_some_and(|origin| {
        super::public_origin::trusted_origin(headers).is_some_and(|trusted| origin.as_bytes() == trusted.as_bytes())
    });
    let navigation = !headers.contains_key(axum::http::header::ORIGIN)
        && headers.get_all("sec-fetch-site").iter().count() == 1
        && matches!(site, Some("same-origin" | "none"));
    let identity = github_identity(&storage, &parts).await;
    if identity.is_none() || !(gate || navigation) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            headers,
        );
    }
    if matches!(site, Some("cross-site" | "same-site")) {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error": "forbidden", "reason": "cross_site_request"}),
            headers,
        );
    }
    let Some(identity) = identity else { return StatusCode::UNAUTHORIZED.into_response() };
    let stored = match storage.stored_github_auth(identity.org_id(), false).await {
        Ok(token) => token,
        Err(_) => return github_redirect(headers, "/?github=error"),
    };
    let Some(token) = stored.as_ref().or(storage.github_token.as_deref()) else {
        let state = match crate::units::oauth_random::random_uuid() {
            Ok(state) => state,
            Err(error) => return error.response(headers),
        };
        let location = github_oauth::start(&storage, &parts, &identity, &state).await;
        let mut response = github_redirect(headers, location.as_deref().unwrap_or("/?github=error"));
        if location.is_some() && github_oauth::set_cookie(&mut response, &state, 600).is_err() {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        return response;
    };
    let Some((external_id, account_name)) = token.owner().await else {
        return github_redirect(headers, "/?github=error");
    };
    save_installation(&storage, headers, &identity, external_id, account_name, "User").await
}

async fn save_installation(
    storage: &ProjectReads,
    headers: &HeaderMap,
    identity: &super::contract::ApiPrincipal,
    external_id: String,
    account_name: String,
    account_type: &str,
) -> Response {
    let stored = sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, \
          provider_metadata, created_at) \
         VALUES (gen_random_uuid(), 'github', $4, $5, $1, $2, $3, '{}'::jsonb, \
          date_trunc('milliseconds', transaction_timestamp())) \
         ON CONFLICT (integration_id, org_id, external_id) DO UPDATE SET \
          connected_by_user_id = EXCLUDED.connected_by_user_id, \
          account_name = EXCLUDED.account_name, \
          account_type = EXCLUDED.account_type, \
          provider_metadata = EXCLUDED.provider_metadata, \
          created_at = EXCLUDED.created_at",
    )
    .bind(external_id)
    .bind(account_name)
    .bind(account_type)
    .bind(identity.org_id())
    .bind(identity.user_id())
    .execute(&storage.pool)
    .await;
    if stored.is_err() {
        return github_redirect(headers, "/?github=error");
    }
    github_redirect(headers, "/?github=connected")
}

#[path = "../github/github-oauth.rs"]
mod github_oauth;
#[cfg(test)]
pub(in crate::units) use github_oauth::GithubOAuth;

async fn github_identity(storage: &ProjectReads, parts: &Parts) -> Option<super::contract::ApiPrincipal> {
    use super::contract::{ApiPrincipal, PrincipalKind, principal};
    let local = crate::connection_metadata::local_operator(parts) && super::request_gate::local_host(parts);
    if !local {
        let origin = super::public_origin::trusted_origin(&parts.headers)?;
        let url = url::Url::parse(&origin).ok()?;
        let host = parts.headers.get(axum::http::header::HOST)?.to_str().ok()?;
        if url.scheme() != "https" || url::Url::parse(&format!("https://{host}/")).ok()?.origin() != url.origin() {
            return None;
        }
    }
    let principal = match parts.extensions.get::<ApiPrincipal>() {
        Some(value) => value.clone(),
        None if local && !principal::has_explicit_credential_headers(&parts.headers) => ApiPrincipal::local(Vec::new(), None),
        None => ApiPrincipal::resolve_input(
            &storage.pool, principal::ResolveInput::extract_view(parts.into()), jiff::Timestamp::now(),
        ).await.ok()?,
    };
    match principal.kind() {
        PrincipalKind::Session { .. } | PrincipalKind::Operator => Some(principal),
        PrincipalKind::Local if local => Some(principal),
        _ => None,
    }
}

pub(super) async fn github_callback(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    let headers = &parts.headers;
    let Some(identity) = github_identity(&storage, &parts).await else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    };
    use github_oauth::Callback;
    match github_oauth::complete(&storage, &parts, &identity).await {
        Ok(Some(Callback::Authorize { url, state })) => {
            let mut response = github_redirect(headers, url.as_str());
            if github_oauth::set_cookie(&mut response, &state, 600).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            response
        }
        Ok(Some(Callback::Installed { id, name, kind })) => {
            let mut response = save_installation(&storage, headers, &identity, id, name, &kind).await;
            if github_oauth::set_cookie(&mut response, "", 0).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            response
        }
        Ok(None) => github_redirect(headers, "/?github=error"),
        Err(error) => error.response(headers),
    }
}

fn github_redirect(headers: &HeaderMap, location: &str) -> Response {
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = location.parse() {
        response.headers_mut().insert(LOCATION, location);
    }
    response.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    super::add_cors(headers, response.headers_mut());
    response
}

fn scarlett_method_not_allowed(request: &Request) -> Response {
    native_json(
        StatusCode::METHOD_NOT_ALLOWED,
        json!({"error": "Method not allowed"}),
        request.headers(),
    )
}

fn scarlett_not_found(request: &Request) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Not found"}),
        request.headers(),
    )
}

fn role_permissions_path(path: &str) -> bool {
    path.strip_prefix("/api/auth/roles/").is_some_and(|tail| {
        let mut segments = tail.split('/');
        matches!(segments.next(), Some(role) if !role.is_empty())
            && segments.next() == Some("permissions")
            && segments.next().is_none()
    })
}

pub(super) async fn unconfigured_auth(request: Request) -> Response {
    use axum::http::Method;

    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let gated = path == "/api/auth/permission-patterns" || (path.starts_with("/api/auth/roles/")
        && !login::has_account(&request));
    if gated && !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let known = matches!(
        path.as_str(),
        "/api/auth/capabilities"
            | "/api/auth/me"
            | "/api/auth/permission-patterns"
            | "/api/auth/sso/callback"
            | "/api/auth/sso/login"
            | "/api/auth/logout"
            | "/api/auth/refresh"
            | "/api/auth/credentials/sign-in"
            | "/api/auth/credentials/sign-up"
    ) || role_permissions_path(&path);
    if !known {
        return scarlett_not_found(&request);
    }
    let sign_up = match (method, path.as_str()) {
        (Method::GET, "/api/auth/capabilities") => return capabilities(request).await,
        (Method::GET, "/api/auth/me") => return current_user(request).await,
        (Method::GET, "/api/auth/permission-patterns") => {
            return native_json(
                StatusCode::OK,
                json!({"patterns": PERMISSION_PATTERN_NAMES}),
                request.headers(),
            );
        }
        (Method::GET, "/api/auth/sso/callback") => return callback(request).await,
        (Method::GET, "/api/auth/sso/login") => return sso::start(request).await,
        (Method::POST, "/api/auth/logout") => return login::session(request, false).await,
        (Method::POST, "/api/auth/refresh") => return login::session(request, true).await,
        (Method::GET, _) if role_permissions_path(&path) => return login::permissions(request).await,
        (Method::POST, "/api/auth/credentials/sign-in") => false,
        (Method::POST, "/api/auth/credentials/sign-up") => true,
        _ => return scarlett_method_not_allowed(&request),
    };
    let (parts, body) = request.into_parts();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return payload_too_large(&parts.headers),
    };
    let value = match parse_credentials_body(&parts.headers, &bytes) {
        Ok(value) => value,
        Err(response) => return response,
    };
    if let Err(response) = validate_credentials_body(&parts.headers, value.as_ref(), sign_up) {
        return response;
    }
    login::credentials(parts, value, sign_up).await
}

struct QueryParams<'a>(Vec<(Cow<'a, str>, Cow<'a, str>)>);

impl<'a> QueryParams<'a> {
    fn parse(query: Option<&'a str>) -> Self {
        Self(
            query
                .map(|query| form_urlencoded::parse(query.as_bytes()).collect())
                .unwrap_or_default(),
        )
    }

    fn string(&self, key: &str) -> Result<Option<&str>, serde_json::Value> {
        let mut values = self.0.iter().filter(|(name, _)| name == key);
        let first = values.next().map(|(_, value)| value.as_ref());
        if values.next().is_some() {
            return Err(json!({
                "field": key,
                "message": "Invalid input: expected string, received array"
            }));
        }
        Ok(first)
    }
}

struct CallbackQuery<'a> {
    state: Option<&'a str>,
    code: Option<&'a str>,
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn too_small(field: &str) -> serde_json::Value {
    json!({
        "field": field,
        "message": "Too small: expected string to have >=1 characters"
    })
}

fn too_big(field: &str, limit: usize) -> serde_json::Value {
    json!({
        "field": field,
        "message": format!("Too big: expected string to have <={limit} characters")
    })
}

fn callback_query<'a>(
    params: &'a QueryParams<'_>,
) -> Result<CallbackQuery<'a>, Vec<serde_json::Value>> {
    let mut issues = Vec::new();
    let mut repeated = false;
    let mut read = |key, issues: &mut Vec<serde_json::Value>| {
        params.string(key).unwrap_or_else(|issue| {
            repeated = true;
            issues.push(issue);
            None
        })
    };
    let code = read("code", &mut issues);
    if code.is_some_and(str::is_empty) {
        issues.push(too_small("code"));
    }
    let state = read("state", &mut issues);
    let error = read("error", &mut issues);
    if error.is_some_and(str::is_empty) {
        issues.push(too_small("error"));
    } else if error.is_some_and(|error| utf16_len(error) > 64) {
        issues.push(too_big("error", 64));
    }
    let error_description = read("error_description", &mut issues);
    if error_description.is_some_and(|description| utf16_len(description) > 256) {
        issues.push(too_big("error_description", 256));
    }
    let present = |value: Option<&str>| value.is_some_and(|value| !value.is_empty());
    if !repeated && present(code) == present(error) {
        issues.push(json!({
            "field": "root",
            "message": "Expected either an authorization code or an OAuth error, but not both"
        }));
    }
    if issues.is_empty() {
        Ok(CallbackQuery { state, code })
    } else {
        Err(issues)
    }
}

fn invalid_query(issues: &[serde_json::Value], headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid query parameters", "issues": issues}),
        headers,
    )
}

async fn callback(request: Request) -> Response {
    let origin = super::public_origin::trusted_origin(request.headers());
    let params = QueryParams::parse(request.uri().query());
    let query = match callback_query(&params) {
        Ok(query) => query,
        Err(issues) => return invalid_query(&issues, request.headers()),
    };
    if let Some(provider) = sso::Provider::configured(request.extensions()) {
        return sso::complete(request.headers(), request.extensions(), provider, query.state, query.code).await;
    }
    if query.code.is_none() {
        return native_json(StatusCode::BAD_REQUEST, json!({
            "error":"access_denied",
            "error_description":"The identity provider rejected the sign-in request."
        }), request.headers());
    }
    let redirect = query
        .state
        .and_then(|state| state.split('|').nth(1))
        .and_then(|encoded| crate::spa::percent_decode(encoded))
        .map_or_else(|| "/".to_owned(), |decoded| decoded.into_owned());
    let own_absolute_url = url::Url::parse(&redirect).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && Some(url.origin().ascii_serialization()) == origin
            && url.username().is_empty() && url.password().is_none()
    });
    let redirect_target = if own_absolute_url {
        redirect
    } else {
        let path = super::request_gate::sanitize_return_to(&redirect);
        format!("{}{path}", origin.unwrap_or_default())
    };
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = format!("{redirect_target}?error=sso_not_configured").parse() {
        response.headers_mut().insert("location", location);
    }
    super::add_cors(request.headers(), response.headers_mut());
    response
}
