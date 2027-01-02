use super::factory_board_routes::explicitly_accepts_json;
use crate::original::Original;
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
    if path.starts_with("/api/auth/")
        && path
            .split('/')
            .all(|segment| crate::factory_spa::percent_decode(segment).is_some())
    {
        return true;
    }
    super::fabro::terminal::registered(method, path)
        || (method == Method::GET
            && (matches!(
                path,
                "/ready" | "/web/verification" | "/web/jira/status" | "/web/jira/projects"
            ) || path_matches("/web/jira/issues/:identifier", path)
                || path_matches("/api/flow/:project/runs", path)
                || path_matches("/api/flow/:project/runs/:run", path)
                || path_matches("/api/flow/:project/runs/:run/diagram", path)
                || path_matches("/web/factory/projects/:id/source-control-catalog", path)))
        || (method == Method::POST
            && (path == "/web/verification/review"
                || path_matches("/api/flow/:project/preview", path)
                || path_matches("/api/flow/:project/runs", path)
                || path_matches("/api/flow/:project/runs/:run/cancel", path)
                || path_matches("/api/flow/:project/runs/:run/answer", path)
                || path_matches("/web/user-sessions/:id/title", path)
                || path_matches("/api/agents/:agentId/network/approval", path)
                || path_matches("/api/agents/:agentId/approve-network-tool-call", path)
                || path_matches("/api/agents/:agentId/decline-network-tool-call", path)
                || path_matches("/api/agents/:agentId/approve-tool-call", path)
                || path_matches("/api/agents/:agentId/decline-tool-call", path)
                || path_matches("/api/agents/:agentId/approve-tool-call-generate", path)
                || path_matches("/api/agents/:agentId/decline-tool-call-generate", path)
                || path_matches("/api/agents/:agentId/stream/ui", path)
                || path_matches(
                    "/api/workflows/:workflowId/restart-all-active-workflow-runs",
                    path,
                )
                || path_matches(
                    "/api/workflows/:workflowId/restart-all-active-workflow-runs-async",
                    path,
                )
                || path_matches("/api/workflows/:workflowId/time-travel-stream", path)))
        || registered_in(ROUTES, &[], false, method, path)
        || super::parity::find(method, path).is_some()
}

pub(super) fn allowed_methods(path: &str) -> Vec<&'static str> {
    [
        (Method::GET, "GET,HEAD"),
        (Method::POST, "POST"),
        (Method::PUT, "PUT"),
        (Method::PATCH, "PATCH"),
        (Method::DELETE, "DELETE"),
    ]
    .into_iter()
    .filter(|(method, _)| is_registered(method, path))
    .map(|(_, allowed)| allowed)
    .collect()
}

pub(super) fn registered_request(request: &Request, path: &str) -> bool {
    if path.starts_with("/web/gitlab/") {
        let configured = request
            .extensions()
            .get::<super::ProjectReads>()
            .is_some_and(|projects| projects.gitlab.is_some());
        return registered_in(&[], GITLAB_ROUTES, configured, request.method(), path);
    }
    is_registered(request.method(), path)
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

pub(super) async fn fallback(State(_original): State<Original>, request: Request) -> Response {
    let routed = super::factory_scarlett_api_stored_agents::hono_routed_path(request.uri().path());
    if *request.method() == Method::GET && request.uri().path() == "/api/openapi.json" {
        return openapi_json(request.headers());
    }
    if matches!(*request.method(), Method::GET | Method::HEAD)
        && request.uri().path() == "/swagger-ui"
    {
        return api_reference_html(request.headers());
    }
    if !registered_request(&request, &routed) {
        if request.method() == Method::OPTIONS {
            return preflight(request.headers());
        }
        if should_serve_spa_fallback(request.method(), request.uri().path(), request.headers()) {
            return welcome_html(request.headers());
        }
        if mcp_path(request.uri().path()) {
            return match *request.method() {
                Method::GET | Method::HEAD => welcome_html(request.headers()),
                _ => not_found(request.headers()),
            };
        }
        return not_found(request.headers());
    }
    super::native_json(
        StatusCode::NOT_IMPLEMENTED,
        serde_json::json!({ "error": "native_route_unavailable" }),
        request.headers(),
    )
}

fn openapi_json(request_headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        include_bytes!(concat!(env!("OUT_DIR"), "/factory-openapi.json")).as_slice(),
    )
        .into_response();
    super::factory_health::add_cors(request_headers, response.headers_mut());
    response
}

fn api_reference_html(request_headers: &HeaderMap) -> Response {
    let mut response = (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, "text/html; charset=UTF-8"),
            (
                axum::http::header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; \
                 base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
        ],
        super::factory_api_reference::page(),
    )
        .into_response();
    super::factory_health::add_cors(request_headers, response.headers_mut());
    response
}

pub(super) fn welcome_html(request_headers: &HeaderMap) -> Response {
    let html = include_str!("../../assets/factory-welcome-template.html");
    let mut response = (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, "text/html"),
            (
                axum::http::header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; \
                 img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
        ],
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
        && !(web_path
            && (!explicitly_accepts_html(request_headers)
                || explicitly_accepts_json(request_headers)))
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
            matches!(
                prefix,
                "api" | "web" | "auth" | "connect" | "health" | "ready"
            ) || (mcp_routes && prefix == "mcp")
        });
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
    let Some(decoded) = path
        .split('/')
        .map(crate::factory_spa::percent_decode)
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    let mut template_segments = template.split('/').peekable();
    let mut path_segments = decoded.iter().map(|segment| segment.as_ref()).peekable();
    loop {
        let (t, p) = (template_segments.next(), path_segments.next());
        match (t, p) {
            (None, None) => return true,
            (Some("*"), _) => return true,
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
            "Content-Type,Authorization,x-scarlett-client-type,x-scarlett-dev-playground,x-scarlett-project,x-scarlett-thread,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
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
    use super::{Route, is_registered, path_matches, registered_in};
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
    fn route_matching_rejects_malformed_escapes_and_preserves_encoded_separators() {
        assert!(path_matches("/api/items/{id}", "/api/items/a%2Fb"));
        assert!(!path_matches("/api/items/{id}/graph", "/api/items/a%2Fb"));
        assert!(!path_matches("/api/items/{id}", "/api/items/a%zz"));
        assert!(!path_matches("/api/items/{id}", "/api/items/a%"));
        assert!(!path_matches("/api/items/{id}", "/api/items/a%0"));
        assert!(is_registered(&Method::GET, "/api/auth/nope"));
        assert!(!is_registered(&Method::GET, "/api/auth/nope%zz"));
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
