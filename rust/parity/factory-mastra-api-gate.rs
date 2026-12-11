//! Deployer and Factory middleware contract for the shipped `/api` server.
//!
//! Deployer `registerAuthMiddleware` is a no-op and its wildcard installs only timeout/CORS
//! (`@mastra/deployer/dist/server/index.js:4136,5141-5150`). Factory separately installs
//! `createFactoryAuthGate` before routing (`@mastra/factory/dist/factory.js:1654-1660`;
//! `auth.js:657-684`), so non-loopback Host/Origin requests get its generic 401 before route
//! matching. `registerRoute` body limits are `:3895-3915`, default 4,718,592 at `:5092-5095`.
//! Factory's default CORS has MCP extras but no credentials unless origins are configured
//! (`@mastra/factory/dist/factory.js:1611-1624`). Hono's method/path miss is 404
//! (`hono/dist/hono-base.js:13-15,261-270`).

use std::time::Duration;

use axum::{
    body::{Body, HttpBody, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;

const DEFAULT_BODY_LIMIT: usize = 4_718_592;
const OBSERVABILITY_BODY_LIMIT: usize = 262_144;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const EXPOSE_HEADERS: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");
const ALLOW_METHODS: HeaderValue = HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS");
const ALLOW_HEADERS: HeaderValue = HeaderValue::from_static(
    "Content-Type,Authorization,A2A-Version,x-mastra-client-type,x-mastra-dev-playground,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
);

pub(super) async fn handle(mut request: Request, next: Next) -> Response {
    if !is_api_path(request.uri().path()) {
        return next.run(request).await;
    }
    let is_head = request.method() == Method::HEAD;
    if is_head {
        *request.method_mut() = Method::GET;
    }
    let is_options = request.method() == Method::OPTIONS;
    let headers = request.headers().clone();
    let mut response = if !is_options
        && !is_public_route(request.method(), request.uri().path())
        && !super::factory_request_gate::local_request(&request)
    {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error":"unauthorized"})),
        )
            .into_response()
    } else {
        match tokio::time::timeout(REQUEST_TIMEOUT, dispatch(request, next)).await {
            Ok(response) => response,
            Err(_) => (
                StatusCode::GATEWAY_TIMEOUT,
                axum::Json(json!({"error":"Gateway Timeout"})),
            )
                .into_response(),
        }
    };
    if is_head {
        let (mut parts, body) = response.into_parts();
        match body.size_hint().exact() {
            Some(length) => {
                parts
                    .headers
                    .insert(header::CONTENT_LENGTH, HeaderValue::from(length));
            }
            None => {
                parts
                    .headers
                    .insert(header::CONNECTION, HeaderValue::from_static("close"));
            }
        }
        response = Response::from_parts(parts, Body::empty());
    }
    apply_cors(&headers, response, is_options)
}

async fn dispatch(request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS {
        return StatusCode::NO_CONTENT.into_response();
    }
    let path = super::factory_mastra_api_stored_agents::hono_routed_path(request.uri().path());
    if !registered_method(request.method(), &path) {
        return not_found();
    }
    let limit = body_limit(request.method(), &path);
    if let Some(limit) = limit {
        let (parts, body) = request.into_parts();
        let bytes = match to_bytes(body, limit).await {
            Ok(bytes) => bytes,
            Err(_) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    axum::Json(json!({"error":"Request body too large"})),
                )
                    .into_response();
            }
        };
        return next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
    }
    next.run(request).await
}

fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// Requests the Factory auth gate lets through under `/api`. Mastra short-circuits user
/// middleware for `createPublicRoute` entries (`requiresAuth: false`;
/// `server-adapter-BiJgaEVB.js:1166-1194`) served at
/// `@mastra/server/dist/server/handlers/auth.js:118-119,185-186,226-227,271-272,342-343,
/// 382-383,416-417,453-454`; the two `requiresAuth: true` auth routes (`auth.js:500-501,
/// 526-527`) stay gated. Factory itself skips the signature-verifying Slack channel webhook
/// (`@mastra/factory/dist/auth.js:630,661-662`).
fn is_public_route(method: &Method, path: &str) -> bool {
    match *method {
        Method::GET => matches!(
            path,
            "/api/auth/capabilities"
                | "/api/auth/me"
                | "/api/auth/sso/login"
                | "/api/auth/sso/callback"
        ),
        Method::POST => {
            matches!(
                path,
                "/api/auth/logout"
                    | "/api/auth/refresh"
                    | "/api/auth/credentials/sign-in"
                    | "/api/auth/credentials/sign-up"
            ) || is_slack_channel_webhook(path)
        }
        _ => false,
    }
}

/// `^/api/agent-controllers/[^/]+/channels/slack/webhook$`
fn is_slack_channel_webhook(path: &str) -> bool {
    path.strip_prefix("/api/agent-controllers/")
        .and_then(|rest| rest.strip_suffix("/channels/slack/webhook"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

fn registered_method(method: &Method, path: &str) -> bool {
    super::factory_route_registry::is_registered(method, path)
        || (method == Method::HEAD
            && super::factory_route_registry::is_registered(&Method::GET, path))
}

fn body_limit(method: &Method, path: &str) -> Option<usize> {
    if !matches!(
        method,
        &Method::POST | &Method::PUT | &Method::PATCH | &Method::DELETE
    ) {
        return None;
    }
    let limited_observability_route = matches!(
        path,
        "/api/observability/traces/delete"
            | "/api/observability/traces/query"
            | "/api/observability/traces/aggregate"
            | "/api/observability/spans/aggregate"
            | "/api/observability/spans/query"
            | "/api/observability/traces/query/fields"
            | "/api/observability/traces/query/values"
            | "/api/observability/threads/query"
    );
    Some(if limited_observability_route {
        OBSERVABILITY_BODY_LIMIT
    } else {
        DEFAULT_BODY_LIMIT
    })
}

fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
}

fn apply_cors(request_headers: &HeaderMap, mut response: Response, is_options: bool) -> Response {
    let response_headers = response.headers_mut();
    if let Some(origin) = request_headers.get(header::ORIGIN) {
        response_headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    response_headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        EXPOSE_HEADERS.clone(),
    );
    if is_options {
        response_headers.insert(
            header::VARY,
            HeaderValue::from_static("Origin, Access-Control-Request-Headers"),
        );
        response_headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, ALLOW_METHODS.clone());
        response_headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, ALLOW_HEADERS.clone());
        response_headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("3600"),
        );
    } else {
        append_vary_origin(response_headers);
    }
    response
}

/// Hono's CORS appends `Origin` to any handler-set `Vary` (one combined value, e.g.
/// `A2A-Version, Origin`) and never repeats it.
fn append_vary_origin(headers: &mut HeaderMap) {
    let existing: Vec<&str> = headers
        .get_all(header::VARY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    if existing.is_empty() {
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
        return;
    }
    let joined = existing.join(", ");
    if joined
        .split(',')
        .any(|token| token.trim().eq_ignore_ascii_case("origin"))
    {
        return;
    }
    if let Ok(value) = HeaderValue::from_str(&format!("{joined}, Origin")) {
        headers.insert(header::VARY, value);
    }
}
