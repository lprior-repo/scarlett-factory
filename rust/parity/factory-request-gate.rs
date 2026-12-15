use std::borrow::Cow;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

struct Route {
    path: &'static str,
    methods: &'static [&'static str],
}

const ROUTES: &[Route] = &[
    Route {
        path: "/web/verification",
        methods: &["GET"],
    },
    Route {
        path: "/web/verification/review",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/source-control-catalog",
        methods: &["GET"],
    },
    Route {
        path: "/ready",
        methods: &["GET"],
    },
    Route {
        path: "/health",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/features",
        methods: &["GET"],
    },
    Route {
        path: "/web/config/default-model",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/config/model-packs",
        methods: &["PUT"],
    },
    Route {
        path: "/web/config/custom-providers",
        methods: &["GET", "POST", "DELETE"],
    },
    Route {
        path: "/web/linear/status",
        methods: &["GET"],
    },
    Route {
        path: "/web/jira/status",
        methods: &["GET"],
    },
    Route {
        path: "/web/channel-accounts",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/intake/bindings",
        methods: &["GET", "PUT", "DELETE"],
    },
    Route {
        path: "/web/intake/config",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/factory/skills",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/feed-events",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/audit",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/skills",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/skills/{name}",
        methods: &["PUT", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/sandbox-envs",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/sandbox-envs/{name}",
        methods: &["PUT", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{board_key}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{board_key}/phases",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/boards/{board_key}/reset",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/activity",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/filter-options",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/starters",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/session-repository",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/working-pull-request",
        methods: &["PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/automation-runs",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/work-items/{work_item_id}/transition",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/runs/start",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/work-items/{id}",
        methods: &["PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/session-rows",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/session-activity",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decision_id}/approve",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decision_id}/dismiss",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/decisions/{decision_id}/retry",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/read-all",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/{action}",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/run-queue",
        methods: &["GET"],
    },
    Route {
        path: "/api/agent-controller/code/sessions/{session_id}/threads/{thread_id}/messages",
        methods: &["GET"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/title",
        methods: &["PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes",
        methods: &["GET", "POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/reorder",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/reroute",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/{route_id}",
        methods: &["GET", "PATCH", "DELETE"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-order",
        methods: &["GET", "PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/dry-run",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/test",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/not-routed",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/not-routed/{decision_id}/route-again",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake/skipped",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment",
        methods: &["GET", "PATCH"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment/build",
        methods: &["POST"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment/builds",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/environment/builds/{build_id}",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/health/thresholds",
        methods: &["GET"],
    },
    Route {
        path: "/web/factory/projects/{id}/metrics",
        methods: &["GET"],
    },
];

const CONTRACT_ROUTES: &[Route] = include!("factory-request-gate-contract-routes.rs");
pub(super) fn response(request: &Request) -> Option<Response> {
    if request.method() == Method::OPTIONS {
        return Some(super::factory_health::options(request.headers()));
    }
    let path = request.uri().path();
    let method = request.method().as_str();
    let allows = |route: &Route| {
        route.methods.contains(&method) || method == "HEAD" && route.methods.contains(&"GET")
    };
    let mut matching = CONTRACT_ROUTES
        .iter()
        .chain(ROUTES.iter())
        .filter(|route| route_matches(route.path, path));
    let Some(first) = matching.next() else {
        return unmatched(request);
    };
    let allowed = if allows(first) {
        Some(first)
    } else {
        matching.find(|route| allows(route))
    };
    if let Some(mode) = auth_mode(allowed.unwrap_or(first).path, method)
        && !local_request(request)
    {
        return Some(unauthorized(mode, request.headers()));
    }
    if allowed.is_some() {
        return None;
    }
    if super::factory_route_registry::should_serve_spa_fallback(
        request.method(),
        request.uri().path(),
        request.headers(),
    ) {
        return None;
    }
    Some(not_found(request))
}

pub(super) fn login_redirect(request: &Request) -> Option<Response> {
    if *request.method() != Method::GET || request.uri().path() != "/login" {
        return None;
    }
    let search = request
        .uri()
        .query()
        .filter(|query| !query.is_empty())
        .map_or_else(String::new, |query| format!("?{query}"));
    Some(redirect(&format!("/signin{search}"), request.headers()))
}

fn unmatched(request: &Request) -> Option<Response> {
    let path = request.uri().path();
    let method = request.method();
    let exempt = path.starts_with("/auth/")
        || *method == Method::POST && matches!(path, "/web/github/webhook" | "/web/gitlab/webhook")
        || *method == Method::GET
            && (path == "/connect/slack" || path.starts_with("/connect/slack/"))
        || path == "/signin"
        || path.starts_with("/assets/")
        || matches!(
            path,
            "/manifest.webmanifest"
                | "/mastra.svg"
                | "/pwa-192.png"
                | "/pwa-512.png"
                | "/apple-touch-icon.png"
        )
        || *method == Method::GET
            && matches!(
                path,
                "/favicon-session-initializing.svg"
                    | "/favicon-session-working.svg"
                    | "/favicon-session-awaiting.svg"
                    | "/favicon-session-error.svg"
            );
    if exempt || local_request(request) {
        return None;
    }
    let navigation = request
        .headers()
        .get(header::ACCEPT)
        .and_then(|accept| accept.to_str().ok())
        .is_some_and(|accept| accept.contains("text/html"));
    if navigation {
        let target = super::raw_uri(request)
            .path_and_query()
            .map_or("/", |target| target.as_str());
        let return_to = sanitize_return_to(target);
        let location = format!("/signin?returnTo={}", encode_uri_component(return_to));
        return Some(redirect(&location, request.headers()));
    }
    Some(unauthorized(AuthMode::Standard, request.headers()))
}

fn sanitize_return_to(raw: &str) -> &str {
    if raw.starts_with('/') && !raw.starts_with("//") && !raw.starts_with("/\\") {
        raw
    } else {
        "/"
    }
}

fn encode_uri_component(raw: &str) -> String {
    let mut encoded = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

fn redirect(location: &str, request_headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::FOUND, [(header::LOCATION, location)]).into_response();
    add_gate_cors(request_headers, response.headers_mut());
    response
}

#[derive(Clone, Copy)]
enum AuthMode {
    Standard,
    SkillCatalog,
    AuthRequired,
}

fn auth_mode(path: &str, method: &str) -> Option<AuthMode> {
    match path {
        "/web/factory/skills" => Some(AuthMode::SkillCatalog),
        "/web/source-control/projects/{id}/sessions" => Some(AuthMode::AuthRequired),
        "/web/factory/projects/{id}/sessions" | "/web/user-sessions/{session_id}/title" => {
            Some(AuthMode::AuthRequired)
        }
        "/web/user-sessions/{session_id}" if matches!(method, "GET" | "HEAD" | "DELETE") => {
            Some(AuthMode::AuthRequired)
        }
        "/web/user-sessions/{session_id}" => None,
        "/health"
        | "/ready"
        | "/web/config/features"
        | "/web/config/default-model"
        | "/web/config/model-packs"
        | "/web/config/custom-providers"
        | "/web/config/providers"
        | "/web/config/models"
        | "/web/github/status"
        | "/web/linear/status"
        | "/web/jira/status"
        | "/web/channel-accounts"
        | "/web/factory/projects/{id}/skills"
        | "/web/factory/projects/{id}/skills/{name}" => None,
        _ => Some(AuthMode::Standard),
    }
}

pub(super) fn local_host(request: &Request) -> bool {
    let authority = request
        .uri()
        .authority()
        .map(|authority| authority.as_str().to_owned())
        .or_else(|| {
            request
                .headers()
                .get(header::HOST)?
                .to_str()
                .ok()
                .map(str::to_owned)
        });
    authority
        .and_then(|authority| url::Url::parse(&format!("http://{authority}")).ok())
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| loopback(&host))
}

pub(super) fn local_request(request: &Request) -> bool {
    if !local_host(request) {
        return false;
    }
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return true;
    };
    if origins.next().is_some() {
        return false;
    }
    origin
        .to_str()
        .ok()
        .and_then(|origin| url::Url::parse(origin).ok())
        .and_then(|origin| origin.host_str().map(str::to_owned))
        .is_some_and(|origin| loopback(&origin))
}

fn loopback(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost"
        || host.ends_with(".localhost")
        || host == "[::1]"
        || host == "::1"
        || ipv4_loopback(&host)
}

fn ipv4_loopback(host: &str) -> bool {
    let mut parts = host.split('.');
    if parts.next() != Some("127") {
        return false;
    }
    let remaining = parts
        .map(|part| {
            !part.is_empty() && part.len() <= 3 && part.bytes().all(|byte| byte.is_ascii_digit())
        })
        .fold((0_u8, true), |(count, valid), part_valid| {
            (count.saturating_add(1), valid && part_valid)
        });
    remaining == (3, true)
}

fn route_matches(pattern: &str, path: &str) -> bool {
    let mut patterns = pattern.split('/');
    let mut paths = path.split('/').map(|segment| {
        crate::factory_spa::percent_decode(segment).unwrap_or(Cow::Borrowed(segment))
    });
    loop {
        match (patterns.next(), paths.next()) {
            (None, None) => return true,
            (Some(pattern), Some(path)) if pattern.starts_with('{') && pattern.ends_with('}') => {
                if path.is_empty() {
                    return false;
                }
            }
            (Some(pattern), Some(path)) if pattern == path => (),
            _ => return false,
        }
    }
}

fn add_gate_cors(headers: &HeaderMap, response: &mut HeaderMap) {
    super::factory_health::add_cors(headers, response);
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let Some(first) = origins.next() else {
        return;
    };
    let Some(second) = origins.next() else {
        return;
    };
    let combined = std::iter::once(second).chain(origins).fold(
        first.as_bytes().to_vec(),
        |mut combined, origin| {
            combined.extend_from_slice(b", ");
            combined.extend_from_slice(origin.as_bytes());
            combined
        },
    );
    if let Ok(origin) = HeaderValue::from_bytes(&combined) {
        response.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
}

fn unauthorized(mode: AuthMode, headers: &HeaderMap) -> Response {
    let body = match mode {
        AuthMode::Standard => r#"{"error":"unauthorized"}"#,
        AuthMode::SkillCatalog => {
            r#"{"error":"unauthorized","message":"Authentication required."}"#
        }
        AuthMode::AuthRequired => r#"{"error":"unauthorized","reason":"auth_required"}"#,
    };
    let mut response = (
        StatusCode::UNAUTHORIZED,
        [(header::CONTENT_TYPE, "application/json")],
        Body::from(body),
    )
        .into_response();
    add_gate_cors(headers, response.headers_mut());
    response
}

pub(super) fn not_found(request: &Request) -> Response {
    let mut response = (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/plain; charset=UTF-8")],
        Body::from("404 Not Found"),
    )
        .into_response();
    add_gate_cors(request.headers(), response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::response;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::StatusCode;

    fn local(method: &str, path: &str) -> Request {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4111")
            .body(Body::empty())
            .expect("valid request")
    }

    const PROJECT: &str = "/web/factory/projects/a1000000-0000-4000-8000-000000000001";

    #[test]
    fn literal_route_is_not_shadowed_by_parameter_sibling() {
        for tail in ["reorder", "reroute"] {
            let request = local("POST", &format!("{PROJECT}/intake-routes/{tail}"));
            assert!(
                response(&request).is_none(),
                "POST {tail} must reach its handler"
            );
        }
    }

    #[test]
    fn parameter_route_still_dispatches_its_own_methods() {
        let request = local("PATCH", &format!("{PROJECT}/intake-routes/some-route"));
        assert!(response(&request).is_none());
    }

    #[test]
    fn method_missing_on_every_matching_route_is_hono_404() {
        let request = local("PUT", &format!("{PROJECT}/intake-routes/reorder"));
        let gated = response(&request).expect("PUT reorder has no route");
        assert_eq!(gated.status(), StatusCode::NOT_FOUND);
    }
}
