use axum::Extension;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::http::header::LOCATION;
use axum::response::Response;
use serde_json::json;

use super::{ProjectReads, local_mutation_request, native_json};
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
fn malformed_json(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": "body",
                "message": "Expected property name or '}' in JSON at position 1 (line 1 column 2)"
            }]
        }),
        headers,
    )
}

pub(super) const BODY_LIMIT: usize = 1_048_576;

pub(super) fn parse_json_body(
    headers: &axum::http::HeaderMap,
    bytes: &[u8],
) -> Result<Option<serde_json::Value>, Response> {
    let is_json = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if !is_json || bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|_| malformed_json(headers))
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

pub(super) fn expected_string_error(
    headers: &axum::http::HeaderMap,
    field: &str,
    received: &str,
) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{
                "field": field,
                "message": format!("Invalid input: expected string, received {received}")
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

fn field_validation_error(headers: &axum::http::HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{"field": field, "message": message}]
        }),
        headers,
    )
}

fn validate_credentials_body(
    headers: &axum::http::HeaderMap,
    value: Option<&serde_json::Value>,
    sign_up: bool,
) -> Result<(), Response> {
    let Some(object) = value.and_then(serde_json::Value::as_object) else {
        return Err(root_object_error(headers, received_type(value)));
    };
    if let Some(field) = object.keys().find(|field| {
        !matches!(field.as_str(), "email" | "password") && !(sign_up && field.as_str() == "name")
    }) {
        return Err(field_validation_error(headers, field, "Unrecognized key"));
    }
    let email = match object.get("email").and_then(serde_json::Value::as_str) {
        Some(email) => email,
        None => {
            return Err(expected_string_error(
                headers,
                "email",
                received_type(object.get("email")),
            ));
        }
    };
    let password = match object.get("password").and_then(serde_json::Value::as_str) {
        Some(password) => password,
        None => {
            return Err(expected_string_error(
                headers,
                "password",
                received_type(object.get("password")),
            ));
        }
    };
    if sign_up
        && let Some(name) = object.get("name")
        && !name.is_string()
    {
        return Err(expected_string_error(
            headers,
            "name",
            received_type(Some(name)),
        ));
    }
    static EMAIL_PATTERN: std::sync::LazyLock<Result<regex::Regex, regex::Error>> =
        std::sync::LazyLock::new(|| {
            regex::Regex::new(
                r"^(?:[A-Za-z0-9_'+\-]+\.)*[A-Za-z0-9_'+\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$",
            )
        });
    let email_is_valid = match EMAIL_PATTERN.as_ref() {
        Ok(pattern) => pattern.is_match(email),
        Err(_) => {
            return Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Internal server error"}),
                headers,
            ));
        }
    };
    if !email_is_valid {
        return Err(field_validation_error(
            headers,
            "email",
            "Invalid email address",
        ));
    }
    if password.is_empty() {
        return Err(field_validation_error(
            headers,
            "password",
            "String must contain at least 1 character(s)",
        ));
    }
    Ok(())
}

pub(super) async fn capabilities(request: Request) -> Response {
    native_json(
        StatusCode::OK,
        json!({"enabled": false, "login": null}),
        request.headers(),
    )
}

pub(super) async fn current_user(request: Request) -> Response {
    native_json(StatusCode::OK, serde_json::Value::Null, request.headers())
}
pub(super) async fn deployer_current_user(request: Request) -> Response {
    if !super::factory_request_gate::local_request(&request) {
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
            "provider": "local"
        }),
        request.headers(),
    )
}

pub(super) async fn github_connect(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    github_start(Extension(storage), request).await
}

async fn github_start(Extension(storage): Extension<ProjectReads>, request: Request) -> Response {
    if !super::factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let site = request
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok());
    if site == Some("cross-site") || (site == Some("same-site") && storage.github_token.is_some()) {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error": "forbidden", "reason": "cross_site_request"}),
            request.headers(),
        );
    }
    let Some(token) = &storage.github_token else {
        let location = github_oauth::start(&storage).await;
        return github_redirect(request, location.as_deref().unwrap_or("/?github=error"));
    };
    let Some((external_id, account_name)) = token.owner().await else {
        return github_redirect(request, "/?github=error");
    };
    save_installation(&storage, request, external_id, account_name, "User").await
}

async fn save_installation(
    storage: &ProjectReads,
    request: Request,
    external_id: String,
    account_name: String,
    account_type: &str,
) -> Response {
    let stored = sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, \
          provider_metadata, created_at) \
         VALUES (gen_random_uuid(), 'github', 'local', 'local', $1, $2, $3, '{}'::jsonb, \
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
    .execute(&storage.pool)
    .await;
    if stored.is_err() {
        return github_redirect(request, "/?github=error");
    }
    github_redirect(request, "/?github=connected")
}

#[path = "factory-github-oauth.rs"]
mod github_oauth;

pub(super) async fn github_callback(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !super::factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let Some((id, name, kind)) =
        github_oauth::complete(&storage, request.uri().query().unwrap_or_default()).await
    else {
        return github_redirect(request, "/?github=error");
    };
    save_installation(&storage, request, id, name, &kind).await
}

fn github_redirect(request: Request, location: &str) -> Response {
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = location.parse() {
        response.headers_mut().insert(LOCATION, location);
    }
    super::add_cors(request.headers(), response.headers_mut());
    response
}

pub(super) async fn platforms(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(StatusCode::OK, json!([]), request.headers())
}
pub(super) async fn installations(Path(platform): Path<String>, request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": format!("Channel \"{platform}\" is not registered. Available: none")}),
        request.headers(),
    )
}

pub(super) async fn unconfigured_auth(mut request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if (path == "/api/auth/permission-patterns" || path.starts_with("/api/auth/roles/"))
        && !local_mutation_request(&request)
    {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let method = request.method().clone();
    if method == axum::http::Method::POST
        || method == axum::http::Method::PUT
        || method == axum::http::Method::PATCH
        || method == axum::http::Method::DELETE
    {
        let (parts, body) = request.into_parts();
        let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => return payload_too_large(&parts.headers),
        };
        let value = match parse_json_body(&parts.headers, &bytes) {
            Ok(value) => value,
            Err(response) => return response,
        };
        if method == axum::http::Method::POST
            && matches!(
                path.as_str(),
                "/api/auth/credentials/sign-in" | "/api/auth/credentials/sign-up"
            )
            && let Err(response) = validate_credentials_body(
                &parts.headers,
                value.as_ref(),
                path == "/api/auth/credentials/sign-up",
            )
        {
            return response;
        }
        request = Request::from_parts(parts, axum::body::Body::from(bytes));
    }
    if path == "/api/auth/permission-patterns" {
        return native_json(
            StatusCode::OK,
            json!({"patterns": PERMISSION_PATTERN_NAMES}),
            request.headers(),
        );
    }
    let (status, message) = match path.as_str() {
        "/api/auth/sso/login" => (StatusCode::NOT_FOUND, "SSO not configured"),
        "/api/auth/logout" => (StatusCode::NOT_FOUND, "Logout not configured"),
        "/api/auth/refresh" => (StatusCode::NOT_FOUND, "Session refresh not configured"),
        "/api/auth/credentials/sign-in" | "/api/auth/credentials/sign-up" => (
            StatusCode::NOT_FOUND,
            "Credentials authentication not configured",
        ),
        path if path.starts_with("/api/auth/roles/") => {
            (StatusCode::FORBIDDEN, "Admin access required")
        }
        _ => return callback(request),
    };
    native_json(status, json!({"error": message}), request.headers())
}

fn callback(request: Request) -> Response {
    let host = request
        .headers()
        .get("x-scarlett-public-host")
        .or_else(|| request.headers().get("x-forwarded-host"))
        .or_else(|| request.headers().get("host"))
        .and_then(|value| value.to_str().ok())
        .map_or("127.0.0.1", |value| value);
    let protocol = if request
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        == Some("https")
    {
        "https"
    } else {
        "http"
    };
    let origin = format!("{protocol}://{host}");
    let query = request.uri().query().map_or("", |query| query);
    let params =
        form_urlencoded::parse(query.as_bytes()).collect::<std::collections::HashMap<_, _>>();
    if let Some(error) = params.get("error") {
        let description = params.get("error_description").map_or(
            "The identity provider rejected the sign-in request.",
            |value| value.as_ref(),
        );
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": error.as_ref(), "error_description": description}),
            request.headers(),
        );
    }
    let redirect = params
        .get("state")
        .and_then(|state| state.split_once('|').map(|(_, path)| path))
        .map_or_else(
            || "/".to_owned(),
            |encoded| {
                let value = format!("redirect={encoded}");
                form_urlencoded::parse(value.as_bytes())
                    .next()
                    .map_or_else(|| "/".to_owned(), |(_, decoded)| decoded.into_owned())
            },
        );
    let redirect_target = if redirect.starts_with("http") {
        url::Url::parse(&redirect)
            .ok()
            .filter(|url| url.scheme() == "http" || url.scheme() == "https")
            .filter(|url| {
                let target_origin = url.origin().ascii_serialization();
                let base_origin = url::Url::parse(&origin)
                    .ok()
                    .map_or_else(String::new, |base| base.origin().ascii_serialization());
                target_origin == base_origin
                    || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            })
            .map_or_else(|| format!("{origin}/"), |_| redirect)
    } else {
        let path = super::factory_request_gate::sanitize_return_to(&redirect);
        format!("{origin}{path}")
    };
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = format!("{redirect_target}?error=sso_not_configured").parse() {
        response.headers_mut().insert("location", location);
    }
    super::add_cors(request.headers(), response.headers_mut());
    response
}

pub(super) async fn channel_action(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let path = request.uri().path().to_owned();
    if request.method() == axum::http::Method::POST && path.ends_with("/connect") {
        let headers = request.headers().clone();
        let bytes = match axum::body::to_bytes(request.into_body(), BODY_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => return payload_too_large(&headers),
        };
        let value = match parse_json_body(&headers, &bytes) {
            Ok(value) => value,
            Err(response) => return response,
        };
        let Some(object) = value.as_ref().and_then(serde_json::Value::as_object) else {
            return root_object_error(&headers, received_type(value.as_ref()));
        };
        if object
            .get("agentId")
            .and_then(serde_json::Value::as_str)
            .is_none()
        {
            return expected_string_error(
                &headers,
                "agentId",
                received_type(object.get("agentId")),
            );
        }
        if let Some(field) = object
            .keys()
            .find(|field| !matches!(field.as_str(), "agentId" | "options"))
        {
            return field_validation_error(&headers, field, "Unrecognized key");
        }
        if let Some(options) = object.get("options")
            && !options.is_object()
        {
            return field_validation_error(
                &headers,
                "options",
                &format!(
                    "Invalid input: expected object, received {}",
                    received_type(Some(options))
                ),
            );
        }
        return channel_not_found(&headers, &path);
    }
    channel_not_found(request.headers(), &path)
}

fn channel_not_found(headers: &axum::http::HeaderMap, path: &str) -> Response {
    let platform = path.split('/').nth(3).map_or("", |platform| platform);
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": format!("Channel \"{platform}\" is not registered. Available: none")}),
        headers,
    )
}

pub(super) async fn v1_routes(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let path = request.uri().path().to_owned();
    if path == "/api/v1/responses" || path.starts_with("/api/v1/responses/") {
        return super::factory_scarlett_api_responses::dispatch(request, &path).await;
    }
    if path == "/api/v1/conversations" || path.starts_with("/api/v1/conversations/") {
        return super::factory_scarlett_api_conversations::dispatch(request, &path).await;
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Not found"}),
        request.headers(),
    )
}
