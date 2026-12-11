//! Exact route-registration view captured from Scarlett's shipped Hono app.

use std::borrow::Cow;
use std::sync::LazyLock;

use super::factory_board_routes::explicitly_accepts_json;
use crate::original::{self, Original};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};

#[derive(Clone, Copy)]
struct Route {
    method: &'static str,
    path: &'static str,
}

include!("factory-route-registry.generated.rs");

pub(super) fn is_registered(method: &Method, path: &str) -> bool {
    static GITLAB_CONFIGURED: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("GITLAB_ACCESS_TOKEN").is_ok_and(|token| !token.trim().is_empty())
    });
    registered_in(ROUTES, GITLAB_ROUTES, *GITLAB_CONFIGURED, method, path)
}

fn registered_in(
    routes: &[Route],
    gitlab_routes: &[Route],
    gitlab_is_configured: bool,
    method: &Method,
    path: &str,
) -> bool {
    routes
        .iter()
        .chain(gitlab_routes.iter().filter(|_| gitlab_is_configured))
        .any(|route| {
            (route.method == "ALL" || route.method.eq_ignore_ascii_case(method.as_str()))
                && path_matches(route.path, path)
        })
}

fn mcp_path(path: &str) -> bool {
    path == "/mcp" || path.starts_with("/mcp/")
}

pub(super) async fn fallback(State(original): State<Original>, request: Request) -> Response {
    let routed = super::factory_mastra_api_stored_agents::hono_routed_path(request.uri().path());
    if matches!(&original, Original::Disabled)
        && matches!(*request.method(), Method::GET | Method::HEAD)
        && request.uri().path() == "/api"
    {
        return api_root_html(request.headers());
    }
    if matches!(&original, Original::Disabled)
        && *request.method() == Method::GET
        && request.uri().path() == "/api/openapi.json"
    {
        return openapi_json(request.headers());
    }
    if matches!(&original, Original::Disabled)
        && matches!(*request.method(), Method::GET | Method::HEAD)
        && request.uri().path() == "/swagger-ui"
        && !explicitly_accepts_html(request.headers())
    {
        return swagger_ui_html(request.headers());
    }
    if matches!(&original, Original::Disabled) && !is_registered(request.method(), &routed) {
        if request.method() == Method::OPTIONS {
            return preflight(request.headers());
        }
        if should_serve_spa_fallback(request.method(), request.uri().path(), request.headers()) {
            return welcome_html(request.headers());
        }
        // `/mcp` is the original's MCP handler path. With MCP disabled, Hono has no route there:
        // GET/HEAD fall through to the welcome page and every other method is a 404.
        if mcp_path(request.uri().path()) {
            return match *request.method() {
                Method::GET | Method::HEAD => welcome_html(request.headers()),
                _ => not_found(request.headers()),
            };
        }
        return not_found(request.headers());
    }
    original::proxy(State(original), request).await
}

/// Exact `GET /api` body from the deployer's `rootHandler`; only `${baseUrl}` varies.
/// `baseUrl` is `new URL(req.url).origin` in the original: lowercased host, default port dropped.
/// Source: node_modules/@mastra/deployer/dist/server/index.js:4326-4449.
fn api_root_html(request_headers: &HeaderMap) -> Response {
    let host = request_headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost");
    let html =
        include_str!("factory-api-root-template.html").replace("${baseUrl}", &http_origin(host));
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=UTF-8")],
        html,
    )
        .into_response();
    super::factory_health::add_cors(request_headers, response.headers_mut());
    response
}

/// `http://<host>` normalized exactly as WHATWG origin serialization: lowercase host, default `:80` dropped.
fn http_origin(host: &str) -> String {
    match url::Url::parse(&format!("http://{host}")) {
        Ok(parsed) => parsed.origin().ascii_serialization(),
        Err(_) => format!("http://{host}"),
    }
}

// Byte-exact `GET /api/openapi.json` body captured from the original (`openapi-fixture/openapi.orig.json`,
// 3255142 bytes, sha256 c19de745...). The original generates it from its route table at startup;
// refresh this snapshot by recapturing that response from a running original.
fn openapi_json(request_headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        include_bytes!("factory-openapi-original.json").as_slice(),
    )
        .into_response();
    super::factory_health::add_cors(request_headers, response.headers_mut());
    response
}

/// Exact `GET /swagger-ui` body from the shipped lab's deployer docs route (`isDev` enabled;
/// lab index.mjs:6826, deployer server/index.js:5178). Captured byte-for-byte from the original.
fn swagger_ui_html(request_headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=UTF-8")],
        include_str!("factory-swagger-ui-template.html"),
    )
        .into_response();
    super::factory_health::add_cors(request_headers, response.headers_mut());
    response
}

fn welcome_html(request_headers: &HeaderMap) -> Response {
    // Exact deployer welcomeHtml output, with only its default API-prefix interpolations.
    // Source: node_modules/@mastra/deployer/dist/server/index.js:4453-4868.
    let html = include_str!("factory-welcome-template.html");
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "text/html")],
        html,
    )
        .into_response();
    super::factory_health::add_cors(request_headers, response.headers_mut());
    response
}
pub(super) fn should_serve_spa_fallback(
    method: &Method,
    path: &str,
    request_headers: &HeaderMap,
) -> bool {
    let web_path = path == "/web" || path.starts_with("/web/");
    let is_api = path == "/api" || path.starts_with("/api/");
    let is_docs = path.starts_with("/swagger-ui") || path.starts_with("/openapi.json");
    let is_registered = is_registered(method, path)
        || (*method == Method::HEAD && is_registered(&Method::GET, path));
    (*method == Method::GET || *method == Method::HEAD)
        && !is_api
        && !is_docs
        && !(path.contains('.') && !path.ends_with(".html"))
        && !(web_path && explicitly_accepts_json(request_headers))
        && !mcp_path(path)
        && !is_registered
}

pub(super) fn should_serve_vite_html_fallback(
    method: &Method,
    path: &str,
    request_headers: &HeaderMap,
) -> bool {
    vite_html_fallback(method, path, request_headers, true)
}

/// With MCP disabled the original registers no `/mcp` route, so its HTML navigations get the UI shell.
pub(super) fn should_serve_vite_html_fallback_mcp_disabled(
    method: &Method,
    path: &str,
    request_headers: &HeaderMap,
) -> bool {
    vite_html_fallback(method, path, request_headers, false)
}

fn vite_html_fallback(
    method: &Method,
    path: &str,
    request_headers: &HeaderMap,
    mcp_routes: bool,
) -> bool {
    let is_get_or_head = *method == Method::GET || *method == Method::HEAD;
    let server_owned = path
        .strip_prefix('/')
        .and_then(|relative| relative.split('/').next())
        .is_some_and(|prefix| {
            matches!(prefix, "api" | "web" | "auth" | "connect" | "health")
                || (mcp_routes && prefix == "mcp")
        });
    // The shipped lab runs `isDev: true` (docs enabled), so `GET /swagger-ui` is the SwaggerUI page.
    let swagger_ui = path == "/swagger-ui";
    let is_registered = is_registered(method, path)
        || (*method == Method::HEAD && is_registered(&Method::GET, path));
    is_get_or_head
        && (path == "/" || explicitly_accepts_html(request_headers))
        && !server_owned
        && (swagger_ui
            || (!path.starts_with("/swagger-ui")
                && !path.starts_with("/openapi.json")
                && !is_registered))
}

fn explicitly_accepts_html(request_headers: &HeaderMap) -> bool {
    request_headers
        .get(axum::http::header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"))
}

fn path_matches(template: &str, path: &str) -> bool {
    let mut template_segments = template.split('/').peekable();
    // Hono matches decoded path segments; a segment that does not decode stays raw.
    let mut path_segments = path
        .split('/')
        .map(|segment| {
            crate::factory_spa::percent_decode(segment).unwrap_or(Cow::Borrowed(segment))
        })
        .peekable();
    loop {
        let (t, p) = (template_segments.next(), path_segments.next());
        match (t, p) {
            (None, None) => return true,
            (Some("*"), _) => return true,
            // Parameterized segments must match non-empty values
            (Some(segment), Some(value)) if segment.starts_with(':') && !value.is_empty() => {}
            (Some(segment), Some(value)) if segment == value => {}
            (Some(segment), None) if segment.starts_with(':') && segment.ends_with('?') => {}
            _ => return false,
        }
        if template_segments.peek().is_none() && path_segments.peek().is_none() {
            return true;
        }
    }
}
pub(super) fn not_found(request_headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    add_default_cors(request_headers, response.headers_mut());
    response
        .headers_mut()
        .remove(axum::http::header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    response
}

pub(super) fn preflight(request_headers: &HeaderMap) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    add_default_cors(request_headers, headers);
    headers.remove(axum::http::header::ACCESS_CONTROL_ALLOW_CREDENTIALS);
    headers.insert(
        axum::http::header::VARY,
        axum::http::HeaderValue::from_static("Origin, Access-Control-Request-Headers"),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
        axum::http::HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS"),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
        axum::http::HeaderValue::from_static(
            "Content-Type,Authorization,A2A-Version,x-mastra-client-type,x-mastra-dev-playground,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
        ),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_MAX_AGE,
        axum::http::HeaderValue::from_static("3600"),
    );
    response
}

fn add_default_cors(request_headers: &HeaderMap, response_headers: &mut HeaderMap) {
    use axum::http::header;

    if let Some(origin) = request_headers
        .get(header::ORIGIN)
        .filter(|value| !value.is_empty())
    {
        response_headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    }
    response_headers.insert(
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        axum::http::HeaderValue::from_static("true"),
    );
    response_headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        axum::http::HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate"),
    );
    response_headers.insert(header::VARY, axum::http::HeaderValue::from_static("Origin"));
}

#[cfg(test)]
mod tests {
    use super::{Route, registered_in};
    use axum::http::Method;
    use axum::{
        body::{Body, to_bytes},
        extract::{Request, State},
        http::{StatusCode, header},
    };

    #[tokio::test]
    async fn native_unknown_web_explicit_json_is_plain_not_found() {
        for accept in ["application/json", "application/json;q=0.5"] {
            let request = Request::builder()
                .method(Method::GET)
                .uri("/web/__route-registry-absent__")
                .header(header::ACCEPT, accept)
                .header(header::ORIGIN, "http://localhost:3000")
                .body(Body::empty())
                .expect("static fixture request");
            let response = super::fallback(State(super::Original::Disabled), request).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/plain; charset=UTF-8"
            );
            assert_eq!(response.headers()[header::VARY], "Origin");
            assert_eq!(
                response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                "http://localhost:3000"
            );
            assert!(
                !response
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            );
            let body = to_bytes(response.into_body(), 64)
                .await
                .expect("short fallback body");
            assert_eq!(body.as_ref(), b"404 Not Found");
        }
    }

    #[test]
    fn gitlab_routes_follow_configured_state_without_changing_other_routes() {
        let routes = [Route {
            method: "GET",
            path: "/web/github/status",
        }];
        let gitlab_routes = [
            Route {
                method: "GET",
                path: "/web/gitlab/status",
            },
            Route {
                method: "POST",
                path: "/web/gitlab/webhook",
            },
        ];

        assert!(!registered_in(
            &routes,
            &gitlab_routes,
            false,
            &Method::GET,
            "/web/gitlab/status",
        ));
        assert!(registered_in(
            &routes,
            &gitlab_routes,
            true,
            &Method::GET,
            "/web/gitlab/status",
        ));
        assert!(registered_in(
            &routes,
            &gitlab_routes,
            true,
            &Method::POST,
            "/web/gitlab/webhook",
        ));
        assert!(registered_in(
            &routes,
            &gitlab_routes,
            false,
            &Method::GET,
            "/web/github/status",
        ));
        assert!(!registered_in(
            &routes,
            &gitlab_routes,
            true,
            &Method::GET,
            "/web/unknown",
        ));
    }
}
