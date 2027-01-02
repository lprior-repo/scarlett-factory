use std::cmp::Ordering;
use std::sync::LazyLock;

use super::board_routes::explicitly_accepts_json;
use super::contract::route_index::{DecodedPath, MatchRules, RouteIndex};
use crate::original::Original;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};

#[derive(Clone, Copy)]
struct Route {
    method: &'static str,
    path: &'static str,
}

impl super::contract::route_index::IndexedRoute for Route {
    fn method(&self) -> &str {
        self.method
    }

    fn path(&self) -> &str {
        self.path
    }
}

include!("route-registry-api.generated.rs");

const GITLAB_ACTIONS: &[Route] = &[
    #[cfg(target_os = "linux")]
    Route { method: "POST", path: "/web/gitlab/projects/:id/push" },
    Route { method: "POST", path: "/web/gitlab/projects/:id/pr" },
    Route { method: "PATCH", path: "/web/gitlab/projects/:id/prs/:number" },
    Route { method: "POST", path: "/web/gitlab/projects/:id/prs/:number/merge" },
    Route { method: "GET", path: "/web/gitlab/projects/:id/prs/:number/discussions" },
    Route { method: "POST", path: "/web/gitlab/projects/:id/prs/:number/discussions" },
    Route { method: "GET", path: "/web/gitlab/projects/:id/prs/:number/pipelines" },
    Route { method: "POST", path: "/web/gitlab/projects/:id/prs/:number/pipelines" },
    Route { method: "GET", path: "/web/gitlab/projects/:id/pipelines/:pipeline/jobs" },
];

static ROUTE_INDEX: LazyLock<RouteIndex<'static, Route>> =
    LazyLock::new(|| RouteIndex::new(ROUTES, MatchRules::Registry, |_, _| Ordering::Equal));

pub(super) fn is_registered(method: &Method, path: &str) -> bool {
    is_registered_decoded(method, &DecodedPath::borrowed(path))
}

pub(super) fn is_registered_decoded(method: &Method, path: &DecodedPath) -> bool {
    let raw = path.raw();
    if raw.starts_with("/api/auth/") && path.segments().is_some() {
        return true;
    }
    let templates_match = |templates: &[&str]| {
        path.segments().is_some_and(|segments| {
            templates.iter().any(|template| {
                super::contract::route_index::template_matches(
                    template,
                    segments.clone(),
                    MatchRules::Registry,
                )
            })
        })
    };
    GITLAB_ACTIONS.iter().any(|route| route.method == method.as_str() && templates_match(&[route.path]))
        || (method == Method::POST && matches!(raw,
            "/auth/gitlab/test" | "/auth/gitlab/disconnect" | "/web/github/pat/test"))
        || super::run_api::terminal::registered(method, raw)
        || (method == Method::GET && raw == super::run_api::board_outcomes::PATH)
        || (method == Method::GET && raw == super::run_api::board_outcomes::OBSERVATORY)
        || (method == Method::GET
            && (matches!(
                raw,
                "/ready" | "/web/verification" | "/web/jira/status" | "/web/jira/projects"
            ) || templates_match(&[
                "/web/jira/issues/:identifier",
                "/api/flow/:project/runs",
                "/api/flow/:project/runs/:run",
                "/api/flow/:project/runs/:run/diagram",
                "/api/flow/:project/runs/:run/replay",
                "/api/knowledge/:knowledgeKey/pages/:pageId/dependents",
                "/api/knowledge/:knowledgeKey/findings",
                "/api/knowledge/:knowledgeKey/pages/:pageId/evidence",
                "/web/factory/projects/:id/source-control-catalog",
                "/web/factory/projects/:id/costs/summary",
                "/web/factory/projects/:id/costs/models",
                "/web/factory/projects/:id/costs/runs",
                "/web/factory/projects/:id/fleet",
                "/web/factory/projects/:id/capacity-holds",
                "/web/factory/projects/:id/routing-review",
                "/web/factory/projects/:id/interviews",
                "/web/factory/projects/:id/goals/roadmap",
                "/web/factory/projects/:id/spec-trace",
            ])))
        || (method == Method::POST
            && (matches!(raw, "/web/verification/review" | "/web/intake/items/import")
                || templates_match(&[
                    "/api/flow/:project/preview",
                    "/api/flow/:project/runs",
                    "/api/flow/:project/runs/:run/cancel",
                    "/api/flow/:project/runs/:run/answer",
                    "/api/flow/:project/runs/:run/compare",
                    "/api/flow/:project/runs/:run/pause",
                    "/api/flow/:project/runs/:run/resume",
                    "/api/knowledge/:knowledgeKey/evidence-links",
                    "/api/knowledge/:knowledgeKey/findings",
                    "/web/factory/projects/:id/interviews",
                    "/web/factory/projects/:id/goals/roadmap",
                    "/web/factory/projects/:id/spec-trace",
                    "/web/factory/projects/:id/goals/assessments",
                    "/web/factory/projects/:id/goals/improvement-decisions",
                    "/web/factory/projects/:id/goals/bet-verdicts",
                    "/web/factory/projects/:id/capacity-grants",
                    "/web/factory/projects/:id/routing-review",
                    "/web/factory/projects/:id/work-items/:item/planning-defer",
                    "/web/factory/projects/:id/work-items/:item/planning-resume",
                    "/web/user-sessions/:id/title",
                    "/api/agents/:agentId/network/approval",
                    "/api/agents/:agentId/approve-network-tool-call",
                    "/api/agents/:agentId/decline-network-tool-call",
                    "/api/agents/:agentId/approve-tool-call",
                    "/api/agents/:agentId/decline-tool-call",
                    "/api/agents/:agentId/approve-tool-call-generate",
                    "/api/agents/:agentId/decline-tool-call-generate",
                    "/api/agents/:agentId/stream/ui",
                    "/api/workflows/:workflowId/restart-all-active-workflow-runs",
                    "/api/workflows/:workflowId/restart-all-active-workflow-runs-async",
                    "/api/workflows/:workflowId/time-travel-stream",
                ])))
        || path
            .segments()
            .is_some_and(|segments| ROUTE_INDEX.find(method, segments).is_some())
        || super::contract::find_decoded(method, path).is_some()
}

pub(super) fn allowed_methods_decoded(path: &DecodedPath) -> Vec<&'static str> {
    [
        (Method::GET, "GET,HEAD"),
        (Method::POST, "POST"),
        (Method::PUT, "PUT"),
        (Method::PATCH, "PATCH"),
        (Method::DELETE, "DELETE"),
    ]
    .into_iter()
    .filter(|(method, _)| is_registered_decoded(method, path))
    .map(|(_, allowed)| allowed)
    .collect()
}

pub(super) fn registered_request_decoded(request: &Request, path: &DecodedPath) -> bool {
    if path.raw().starts_with("/web/gitlab/") {
        return registered_in_decoded(GITLAB_ACTIONS, GITLAB_ROUTES, true, request.method(), path);
    }
    is_registered_decoded(request.method(), path)
}

#[cfg(test)]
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

fn registered_in_decoded(
    routes: &[Route],
    gitlab_routes: &[Route],
    gitlab_is_configured: bool,
    method: &Method,
    path: &DecodedPath,
) -> bool {
    let Some(segments) = path.segments() else {
        return false;
    };
    routes
        .iter()
        .chain(gitlab_routes.iter().filter(|_| gitlab_is_configured))
        .any(|route| {
            (route.method == "ALL" || route.method.eq_ignore_ascii_case(method.as_str()))
                && super::contract::route_index::template_matches(
                    route.path,
                    segments.clone(),
                    MatchRules::Registry,
                )
        })
}

fn mcp_path(path: &str) -> bool {
    path == "/mcp" || path.starts_with("/mcp/")
}

pub(super) async fn fallback(State(_original): State<Original>, request: Request) -> Response {
    let decoded;
    let routed = match request.extensions().get::<DecodedPath<'static>>() {
        Some(path) => path,
        None => {
            decoded =
                DecodedPath::new(super::stored_agents::hono_routed_path(request.uri().path()));
            &decoded
        }
    };
    if *request.method() == Method::GET && request.uri().path() == "/api/openapi.json" {
        return openapi_json(request.headers());
    }
    if matches!(*request.method(), Method::GET | Method::HEAD)
        && request.uri().path() == "/swagger-ui"
    {
        return api_reference_html(request.headers());
    }
    if !registered_request_decoded(&request, routed) {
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
    super::health::add_cors(request_headers, response.headers_mut());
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
        super::api_reference::page(),
    )
        .into_response();
    super::health::add_cors(request_headers, response.headers_mut());
    response
}

pub(super) fn welcome_html(request_headers: &HeaderMap) -> Response {
    let html = include_str!("../../../assets/factory-welcome-template.html");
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
    super::health::add_cors(request_headers, response.headers_mut());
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

#[cfg(test)]
fn path_matches(template: &str, path: &str) -> bool {
    let Some(decoded) = path
        .split('/')
        .map(crate::spa::percent_decode)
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
    use super::{DecodedPath, ROUTES, Route, is_registered, path_matches, registered_in};
    use crate::units::contract::route_index::{MatchRules, RouteIndex};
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
                .extension(crate::connection_metadata::loopback())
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
        assert!(path_matches("/api/items/:id", "/api/items/a%2Fb"));
        assert!(!path_matches("/api/items/:id/graph", "/api/items/a%2Fb"));
        assert!(!path_matches("/api/items/:id", "/api/items/a%zz"));
        assert!(!path_matches("/api/items/:id", "/api/items/a%"));
        assert!(!path_matches("/api/items/:id", "/api/items/a%0"));
        assert!(is_registered(&Method::GET, "/api/auth/nope"));
        assert!(!is_registered(&Method::GET, "/api/auth/nope%zz"));
    }

    #[test]
    fn indexed_registry_matches_the_linear_router() {
        for route in ROUTES {
            let sample = route
                .path
                .split('/')
                .map(|segment| {
                    if segment.starts_with(':') {
                        "value"
                    } else {
                        segment
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            for path in [
                sample.clone(),
                format!("{sample}/"),
                sample.replacen("value", "a%2Fb", 1),
                sample.replacen("value", "a%zz", 1),
                "/api/__route_index_absent__".to_owned(),
            ] {
                for method in [
                    Method::GET,
                    Method::HEAD,
                    Method::POST,
                    Method::PUT,
                    Method::PATCH,
                    Method::DELETE,
                ] {
                    let decoded = DecodedPath::new(path.clone());
                    let indexed = decoded.segments().is_some_and(|segments| {
                        super::ROUTE_INDEX.find(&method, segments).is_some()
                    });
                    let linear = registered_in(ROUTES, &[], false, &method, &path);
                    assert_eq!(indexed, linear, "{method} {path}");
                }
            }
        }
    }

    #[test]
    fn indexed_registry_resolves_conflicting_static_parameter_and_wildcard_routes() {
        let routes = [
            Route {
                method: "GET",
                path: "/api/items/:id",
            },
            Route {
                method: "GET",
                path: "/api/items/special",
            },
            Route {
                method: "GET",
                path: "/api/items/*",
            },
            Route {
                method: "GET",
                path: "/api/items/:id/detail",
            },
            Route {
                method: "POST",
                path: "/api/items/:id",
            },
            Route {
                method: "GET",
                path: "/api/anything",
            },
            Route {
                method: "ALL",
                path: "/api/fallback/*",
            },
        ];
        let paths = [
            "/api/items/special",
            "/api/items/value",
            "/api/items/special/detail",
            "/api/items/value/detail",
            "/api/items/value/deeper",
            "/api/items/",
            "/api/items",
            "/api/items/value/",
            "/api/items/a%2Fb",
            "/api/items/a%20b",
            "/api/items/special%2Fdetail",
            "/api/items/a%zz",
            "/api/items/a%",
            "/api/fallback",
            "/api/fallback/deeper",
            "/api/fallback/deeper/more",
            "/api/anything",
            "/api/absent",
        ];
        let index = RouteIndex::new(&routes, MatchRules::Registry, |_, _| {
            std::cmp::Ordering::Equal
        });
        for method in [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ] {
            for path in &paths {
                let decoded = DecodedPath::borrowed(path);
                let indexed = decoded
                    .segments()
                    .is_some_and(|segments| index.find(&method, segments).is_some());
                let linear = routes.iter().any(|route| {
                    (route.method == "ALL" || route.method.eq_ignore_ascii_case(method.as_str()))
                        && path_matches(route.path, path)
                });
                assert_eq!(indexed, linear, "{method} {path}");
            }
        }
        let finds = |method: &Method, path: &str| {
            DecodedPath::borrowed(path)
                .segments()
                .and_then(|segments| index.find(method, segments))
                .is_some()
        };
        assert!(finds(&Method::GET, "/api/items/special"));
        assert!(finds(&Method::GET, "/api/items/value/deeper"));
        assert!(finds(&Method::GET, "/api/items/a%2Fb"));
        assert!(finds(&Method::POST, "/api/items/value"));
        assert!(!finds(&Method::HEAD, "/api/items/special"));
        assert!(!finds(&Method::GET, "/api/items/a%zz"));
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
