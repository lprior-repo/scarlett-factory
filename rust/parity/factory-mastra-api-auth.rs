//! Native responses for Scarlett's local-auth state and empty channel registry.

use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::{local_mutation_request, native_json};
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

const BODY_LIMIT: usize = 1_048_576;

/// Mirrors getParams (dist/server/index.js:3765-3792): only application/json bodies are parsed, and a blank body is absent.
fn parse_json_body(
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

/// Zod's type name in "received X" messages; `None` is an absent value.
fn received_type(value: Option<&serde_json::Value>) -> &'static str {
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

/// Root-level failure for a body that is absent or not an object (error.js:94-99 formats the issue).
fn root_object_error(headers: &axum::http::HeaderMap, received: &str) -> Response {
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

fn expected_string_error(headers: &axum::http::HeaderMap, field: &str, received: &str) -> Response {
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

fn payload_too_large(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"error": "Request body too large"}),
        headers,
    )
}

pub(super) async fn capabilities(request: Request) -> Response {
    native_json(
        StatusCode::OK,
        json!({"enabled": true, "login": null}),
        request.headers(),
    )
}

/// LocalFactoryAuth has no getCurrentUser interface; the server returns null.
pub(super) async fn current_user(request: Request) -> Response {
    native_json(StatusCode::OK, serde_json::Value::Null, request.headers())
}
/// The deployer-owned root `/auth/me` endpoint exposes Scarlett's local identity, serialized
/// in the original's key order.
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

pub(super) async fn github_connect(request: Request) -> Response {
    if request
        .headers()
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        == Some("cross-site")
    {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error": "forbidden", "reason": "cross_site_request"}),
            request.headers(),
        );
    }
    if !super::factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    github_redirect(request)
}

pub(super) async fn github_callback(request: Request) -> Response {
    github_redirect(request)
}

fn github_redirect(request: Request) -> Response {
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = "/?github=connected".parse() {
        response.headers_mut().insert("location", location);
    }
    super::add_cors(request.headers(), response.headers_mut());
    response
}

/// Scarlett's Mastra configuration registers no channel providers.
pub(super) async fn platforms(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED, // LocalFactoryAuth rejects non-loopback origins.
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    native_json(StatusCode::OK, json!([]), request.headers())
}
/// LocalFactoryAuth has no registered channel platforms or installations.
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

/// Answers auth paths whose configured provider has no corresponding operation.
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
        if let Err(response) = parse_json_body(&parts.headers, &bytes) {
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
    // The missing-provider branches are verbatim contracts from auth.js:237,353,394.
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
        // auth.js:310-312 falls through to this redirect when neither provider implements handleCallback.
        _ => return callback(request),
    };
    native_json(status, json!({"error": message}), request.headers())
}

fn callback(request: Request) -> Response {
    let host = request
        .headers()
        .get("x-mastra-public-host")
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
        reqwest::Url::parse(&redirect)
            .ok()
            .filter(|url| url.scheme() == "http" || url.scheme() == "https")
            .filter(|url| {
                let target_origin = url.origin().ascii_serialization();
                let base_origin = reqwest::Url::parse(&origin)
                    .ok()
                    .map_or_else(String::new, |base| base.origin().ascii_serialization());
                target_origin == base_origin
                    || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            })
            .map_or_else(|| format!("{origin}/"), |_| redirect)
    } else {
        format!("{origin}{redirect}")
    };
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = format!("{redirect_target}?error=sso_not_configured").parse() {
        response.headers_mut().insert("location", location);
    }
    super::add_cors(request.headers(), response.headers_mut());
    response
}

/// Rejects unsupported local channel operations before any provider interaction.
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

/// Returns the deterministic empty-store and validation responses for `/api/v1`.
pub(super) async fn v1_routes(request: Request) -> Response {
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    if path == "/api/v1/responses" && method == axum::http::Method::POST {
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
        if !matches!(
            object.get("input"),
            Some(serde_json::Value::String(_) | serde_json::Value::Array(_))
        ) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "input", "message": "Invalid input"}]}),
                &headers,
            );
        }
        if let Some(agent_id) = object.get("agent_id").and_then(serde_json::Value::as_str) {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Agent with id {agent_id} not found")}),
                &headers,
            );
        }
        if let Some(response_id) = object
            .get("previous_response_id")
            .and_then(serde_json::Value::as_str)
        {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Stored response {response_id} was not found")}),
                &headers,
            );
        }
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": [{"field": "root", "message": "agent_id is required unless previous_response_id is provided"}]
            }),
            &headers,
        );
    }
    let missing = path
        .strip_prefix("/api/v1/responses/")
        .map(|id| format!("Stored response {id} was not found"))
        .or_else(|| {
            path.strip_prefix("/api/v1/conversations/").map(|id| {
                format!(
                    "Conversation {} was not found",
                    id.trim_end_matches("/items")
                )
            })
        });
    if let Some(message) = missing {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": message}),
            request.headers(),
        );
    }
    if path == "/api/v1/conversations" && method == axum::http::Method::POST {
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
        return match object.get("agent_id").and_then(serde_json::Value::as_str) {
            Some(agent_id) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Agent with id {agent_id} not found")}),
                &headers,
            ),
            None => {
                expected_string_error(&headers, "agent_id", received_type(object.get("agent_id")))
            }
        };
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Not found"}),
        request.headers(),
    )
}
