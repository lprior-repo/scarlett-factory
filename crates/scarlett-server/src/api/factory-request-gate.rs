use std::borrow::Cow;

use axum::body::{Body, HttpBody};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, header};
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
        path: "/web/config/custom-providers",
        methods: &["GET", "POST", "DELETE"],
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
        path: "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/{action}",
        methods: &["POST"],
    },
    Route {
        path: "/api/agent-controller/code/sessions/{session_id}/threads/{thread_id}/messages",
        methods: &["GET"],
    },
    Route {
        path: "/web/user-sessions/{session_id}/title",
        methods: &["POST", "PUT"],
    },
    Route {
        path: "/web/factory/projects/{id}/intake-routes/reroute",
        methods: &["POST"],
    },
];

const CONTRACT_ROUTES: &[Route] = include!("factory-request-gate-contract-routes.rs");
const BROWSER_READS: &[&str] = &[
    "/web/factory/projects/{id}/run-queue",
    "/web/factory/projects/{id}/session-rows",
    "/web/factory/projects/{id}/work-items",
];

// Chromium sends Origin on QUERY but omits it on same-origin GET. Authorize
// the original request before routing these bodyless reads through the GET gate.
pub(super) fn board_query(request: &mut Request) -> Option<Response> {
    let route = matching_routes(request.uri().path(), "GET").1;
    if !matches!(
        route.map(|r| r.path),
        Some(
            "/web/factory/projects"
                | "/web/factory/projects/{id}"
                | "/web/factory/projects/{id}/boards"
                | "/web/factory/projects/{id}/boards/{board_key}"
                | "/web/factory/projects/{id}/boards/{board_key}/phases"
        )
    ) {
        return Some(StatusCode::METHOD_NOT_ALLOWED.into_response());
    }
    if !browser_mutation_allowed(request) || request.body().size_hint().exact() != Some(0) {
        return Some(bad_request(request.headers()));
    }
    if !local_request(request) {
        return Some(unauthorized(RouteAuth::Standard, request.headers()));
    }
    *request.method_mut() = Method::GET;
    None
}

pub(super) fn response(request: &Request) -> Option<Response> {
    if request.method() == Method::OPTIONS {
        return Some(super::factory_health::options(request.headers()));
    }
    if request.headers().get_all(header::ORIGIN).iter().count() > 1 {
        return Some(bad_request(request.headers()));
    }
    let path = request.uri().path();
    let method = request.method().as_str();
    let (first, allowed) = matching_routes(path, method);
    let Some(first) = first else {
        return unmatched(request);
    };
    if !browser_mutation_allowed(request) {
        return Some(bad_request(request.headers()));
    }
    let mode = auth_mode(allowed.unwrap_or(first).path, method);
    if !matches!(mode, RouteAuth::PublicReadOnly) && !local_request(request) {
        return Some(unauthorized(mode, request.headers()));
    }
    if allowed.is_some() {
        return None;
    }
    if matches!(
        first.path,
        "/web/factory/projects/{id}/decisions/{decision_id}/approve"
            | "/web/factory/projects/{id}/decisions/{decision_id}/dismiss"
            | "/web/factory/projects/{id}/decisions/{decision_id}/retry"
    ) {
        return Some(not_found(request));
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

fn matching_routes(path: &str, method: &str) -> (Option<&'static Route>, Option<&'static Route>) {
    let allows = |route: &Route| {
        route.methods.contains(&method) || method == "HEAD" && route.methods.contains(&"GET")
    };
    let mut matching = CONTRACT_ROUTES
        .iter()
        .chain(ROUTES.iter())
        .filter(|route| route_matches(route.path, path));
    let Some(first) = matching.next() else {
        return (None, None);
    };
    let allowed = if allows(first) {
        Some(first)
    } else {
        matching.find(|route| allows(route))
    };
    (Some(first), allowed)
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
        || path == "/signin"
        || path.starts_with("/assets/")
        || matches!(
            path,
            "/manifest.webmanifest"
                | "/scarlett.svg"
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
    Some(unauthorized(RouteAuth::Standard, request.headers()))
}

pub(super) fn sanitize_return_to(raw: &str) -> &str {
    // Browsers read `//host`, `/\\host` and `/<tab>/host` as another site.
    if raw.starts_with('/')
        && !raw.starts_with("//")
        && !raw.contains(|character: char| character == '\\' || character.is_control())
    {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteAuth {
    PublicReadOnly,
    Standard,
    SkillCatalog,
    AuthRequired,
}

fn auth_mode(path: &str, method: &str) -> RouteAuth {
    match path {
        "/web/factory/skills" => RouteAuth::SkillCatalog,
        "/web/config/custom-providers"
        | "/web/config/custom-providers/{id}"
        | "/web/config/default-model"
        | "/web/config/model-packs"
        | "/web/factory/projects/{id}/skills"
        | "/web/factory/projects/{id}/skills/{name}" => RouteAuth::Standard,
        "/web/source-control/projects/{id}/sessions"
        | "/web/factory/projects/{id}/sessions"
        | "/web/user-sessions/{session_id}/title"
        | "/web/user-sessions/{session_id}" => RouteAuth::AuthRequired,
        "/health"
        | "/ready"
        | "/web/config/features"
        | "/web/config/providers"
        | "/web/config/models"
        | "/web/github/status"
        | "/web/linear/status"
            if matches!(method, "GET" | "HEAD") =>
        {
            RouteAuth::PublicReadOnly
        }
        _ if matches!(method, "GET" | "HEAD") => RouteAuth::PublicReadOnly,
        _ => RouteAuth::Standard,
    }
}

pub(super) fn local_host(request: &Request) -> bool {
    let Some(request_origin) = request_origin(request) else {
        return false;
    };
    request_origin.host_str().is_some_and(loopback)
}

pub(super) fn local_read(request: &Request) -> bool {
    if !matches!(*request.method(), Method::GET | Method::HEAD)
        || !BROWSER_READS
            .iter()
            .any(|pattern| route_matches(pattern, request.uri().path()))
    {
        return local_request(request);
    }
    let headers = request.headers();
    if !only_header(headers, "sec-fetch-site", b"same-origin")
        || !host_header_loopback(headers)
        || headers.contains_key(header::FORWARDED)
        || headers.contains_key("x-forwarded-host")
        || headers.get_all(header::HOST).iter().count() > 1
        || headers.get_all("x-forwarded-proto").iter().count() > 1
    {
        return false;
    }
    if headers.contains_key(header::ORIGIN) {
        return local_request(request);
    }
    direct_request(headers)
        && request_origin(request).is_some_and(|origin| {
            origin.scheme() == "http" && origin.host_str().is_some_and(loopback)
        })
}

fn only_header(headers: &HeaderMap, name: &str, expected: &[u8]) -> bool {
    let mut values = headers.get_all(name).iter();
    values
        .next()
        .is_some_and(|value| value.as_bytes() == expected)
        && values.next().is_none()
}

fn host_header_loopback(headers: &HeaderMap) -> bool {
    let Some(host) = headers
        .get_all(header::HOST)
        .iter()
        .next()
        .and_then(|host| host.to_str().ok())
    else {
        return false;
    };
    let host = if host.starts_with('[') {
        host.trim_start_matches('[').split(']').next().unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    loopback(host)
}

fn direct_request(headers: &HeaderMap) -> bool {
    !headers.contains_key("x-forwarded-proto")
        || only_header(headers, "x-forwarded-proto", b"http")
}

pub(super) fn native_flow_read(request: &Request) -> bool {
    if request.method() != Method::GET || !native_flow_path(request.uri().path()) {
        return false;
    }
    let mut sites = request.headers().get_all("sec-fetch-site").iter();
    let site = sites.next();
    if sites.next().is_some() || site.is_some_and(|site| site.as_bytes() != b"same-origin") {
        return false;
    }
    if request.headers().contains_key(header::ORIGIN) {
        return local_request(request);
    }
    site.is_some() && local_host(request)
}

fn native_flow_path(path: &str) -> bool {
    let Some(path) = path.strip_prefix("/api/flow/") else {
        return false;
    };
    let mut segments = path.split('/');
    let segment = |value: Option<&str>| {
        value.is_some_and(|value| {
            !value.is_empty()
                && value.len() <= 128
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    };
    if !segment(segments.next()) || segments.next() != Some("runs") {
        return false;
    }
    let Some(run) = segments.next() else {
        return true;
    };
    if !segment(Some(run)) {
        return false;
    }
    match segments.next() {
        None => true,
        Some("diagram") => segments.next().is_none(),
        Some(_) => false,
    }
}

pub(super) fn local_request(request: &Request) -> bool {
    if !local_host(request) {
        return false;
    }
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next() else {
        return false;
    };
    if origins.next().is_some() {
        return false;
    }
    let Some(origin) = origin
        .to_str()
        .ok()
        .and_then(|origin| url::Url::parse(origin).ok())
        .filter(valid_origin)
    else {
        return false;
    };
    let Some(request_origin) = request_origin(request) else {
        return false;
    };
    origin.scheme() == request_origin.scheme()
        && origin
            .host_str()
            .zip(request_origin.host_str())
            .is_some_and(|(origin_host, request_host)| {
                loopback(origin_host)
                    && origin_host.eq_ignore_ascii_case(request_host)
                    && origin.port_or_known_default() == request_origin.port_or_known_default()
            })
}

fn valid_origin(origin: &url::Url) -> bool {
    matches!(origin.scheme(), "http" | "https")
        && origin.username().is_empty()
        && origin.password().is_none()
        && origin.path() == "/"
        && origin.query().is_none()
        && origin.fragment().is_none()
}

fn request_origin(request: &Request) -> Option<url::Url> {
    let scheme = match request.uri().scheme_str() {
        Some(scheme @ ("http" | "https")) => scheme,
        Some(_) => return None,
        None => match request.headers().get("x-forwarded-proto") {
            Some(value) => {
                let value = value.to_str().ok()?.trim();
                if !matches!(value, "http" | "https") {
                    return None;
                }
                value
            }
            None => "http",
        },
    };
    let authority = request
        .uri()
        .authority()
        .map(|authority| authority.as_str())
        .or_else(|| request.headers().get(header::HOST)?.to_str().ok())?;
    let origin = url::Url::parse(&format!("{scheme}://{authority}")).ok()?;
    valid_origin(&origin).then_some(origin)
}

fn loopback(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "localhost" || host == "[::1]" || host == "::1" || ipv4_loopback(&host)
}

fn ipv4_loopback(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|address| address.is_loopback())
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
    if origins.next().is_some() {
        return;
    }
    response.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, first.clone());
}

fn browser_mutation_allowed(request: &Request) -> bool {
    if matches!(
        request.method(),
        &Method::GET | &Method::HEAD | &Method::OPTIONS
    ) {
        return true;
    }
    request
        .headers()
        .get("Sec-Fetch-Site")
        .and_then(|value| value.to_str().ok())
        .is_none_or(|site| matches!(site, "same-origin" | "none"))
        && request.headers().get_all(header::ORIGIN).iter().count() <= 1
}

fn bad_request(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::BAD_REQUEST, Body::from("Bad Request")).into_response();
    add_gate_cors(headers, response.headers_mut());
    response
}

fn unauthorized(mode: RouteAuth, headers: &HeaderMap) -> Response {
    let body = match mode {
        RouteAuth::Standard => r#"{"error":"unauthorized"}"#,
        RouteAuth::SkillCatalog => {
            r#"{"error":"unauthorized","message":"Authentication required."}"#
        }
        RouteAuth::AuthRequired => r#"{"error":"unauthorized","reason":"auth_required"}"#,
        RouteAuth::PublicReadOnly => r#"{"error":"unauthorized"}"#,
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
    use super::{local_read, matching_routes, response};
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::StatusCode;

    fn local(method: &str, path: &str) -> Request {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4111")
            .header("origin", "http://127.0.0.1:4111")
            .body(Body::empty())
            .expect("valid request")
    }

    fn request(method: &str, path: &str, host: &str, origin: &str) -> Request {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", host)
            .header("origin", origin)
            .body(Body::empty())
            .expect("valid request")
    }

    const PROJECT: &str = "/web/factory/projects/a1000000-0000-4000-8000-000000000001";

    #[test]
    fn literal_route_is_not_shadowed_by_parameter_sibling() {
        for (tail, expected_route) in [
            (
                "reorder",
                "/web/factory/projects/{id}/intake-routes/reorder",
            ),
            (
                "reroute",
                "/web/factory/projects/{id}/intake-routes/reroute",
            ),
        ] {
            let path = format!("{PROJECT}/intake-routes/{tail}");
            let (first, allowed) = matching_routes(&path, "POST");
            assert_eq!(
                first.map(|route| route.path),
                Some("/web/factory/projects/{id}/intake-routes/{route_id}"),
                "the parameter route is considered first for {tail}"
            );
            assert_eq!(
                allowed.map(|route| route.path),
                Some(expected_route),
                "POST {tail} must select its literal contract route"
            );
            let request = local("POST", &path);
            assert!(
                response(&request).is_none(),
                "POST {tail} must reach its handler"
            );
        }
    }

    #[test]
    fn parameter_route_still_dispatches_its_own_methods() {
        let path = format!("{PROJECT}/intake-routes/some-route");
        let (_, allowed) = matching_routes(&path, "PATCH");
        assert_eq!(
            allowed.map(|route| route.path),
            Some("/web/factory/projects/{id}/intake-routes/{route_id}")
        );
        let request = local("PATCH", &path);
        assert!(response(&request).is_none());
    }

    #[test]
    fn method_missing_on_every_matching_route_is_hono_404() {
        let request = local("PUT", &format!("{PROJECT}/intake-routes/reorder"));
        let gated = response(&request).expect("PUT reorder has no route");
        assert_eq!(gated.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn factory_mutations_enforce_local_host_and_origin() {
        let project_skills = format!("{PROJECT}/skills");
        let named_skill = format!("{project_skills}/example");
        let mutations = [
            ("POST", "/web/config/custom-providers".to_owned()),
            ("DELETE", "/web/config/custom-providers/example".to_owned()),
            ("PUT", "/web/config/default-model".to_owned()),
            ("PUT", "/web/config/model-packs".to_owned()),
            ("POST", project_skills),
            ("PUT", named_skill.clone()),
            ("DELETE", named_skill),
        ];
        for (method, path) in mutations {
            let remote_host = request(method, &path, "example.com", "http://localhost");
            let gated = response(&remote_host).expect("factory mutation must be gated");
            assert_eq!(
                gated.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path} accepted a remote Host"
            );

            let remote_origin = request(method, &path, "127.0.0.1:4111", "https://example.com");
            let gated = response(&remote_origin).expect("factory mutation must be gated");
            assert_eq!(
                gated.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path} accepted a remote Origin"
            );

            let local_origin = request(method, &path, "127.0.0.1:4111", "http://127.0.0.1:4111");
            assert!(
                response(&local_origin).is_none(),
                "{method} {path} rejected a local Host and Origin"
            );
        }
    }

    #[test]
    fn custom_provider_routes_require_local_host_and_origin() {
        let provider = "/web/config/custom-providers/example";
        for (method, path) in [
            ("GET", "/web/config/custom-providers"),
            ("HEAD", "/web/config/custom-providers"),
            ("POST", "/web/config/custom-providers"),
            ("DELETE", "/web/config/custom-providers"),
            ("DELETE", provider),
        ] {
            let (first, allowed) = matching_routes(path, method);
            assert!(
                first.is_some(),
                "{method} {path} must match a provider route"
            );
            assert!(
                allowed.is_some(),
                "{method} {path} must be an allowed route"
            );

            let remote_host = request(method, path, "example.com", "http://localhost");
            let gated = response(&remote_host).expect("provider route must be host-gated");
            assert_eq!(
                gated.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path} accepted a remote Host"
            );

            let remote_origin = request(method, path, "127.0.0.1:4111", "https://example.com");
            let gated = response(&remote_origin).expect("provider route must be origin-gated");
            assert_eq!(
                gated.status(),
                StatusCode::UNAUTHORIZED,
                "{method} {path} accepted a remote Origin"
            );

            let local_request = request(method, path, "127.0.0.1:4111", "http://127.0.0.1:4111");
            assert!(
                response(&local_request).is_none(),
                "{method} {path} rejected a local request"
            );
        }
    }

    #[test]
    fn local_origin_must_match_request_scheme_host_and_effective_port() {
        let path = "/web/config/custom-providers";
        for (origin, host, message) in [
            ("http://127.0.0.1:4112", "127.0.0.1:4111", "different port"),
            (
                "https://127.0.0.1:4111",
                "127.0.0.1:4111",
                "different scheme",
            ),
            ("http://localhost:4111", "127.0.0.1:4111", "different host"),
        ] {
            let request = request("POST", path, host, origin);
            let gated = response(&request).expect("cross-origin mutation must be gated");
            assert_eq!(
                gated.status(),
                StatusCode::UNAUTHORIZED,
                "accepted a local Origin with {message}"
            );
        }

        let default_http_port = request("POST", path, "127.0.0.1:80", "http://127.0.0.1");
        assert!(
            response(&default_http_port).is_none(),
            "omitted HTTP port must match the request's effective default port"
        );

        let mut no_origin = local("POST", path);
        no_origin.headers_mut().remove("origin");
        assert_eq!(
            response(&no_origin)
                .expect("missing Origin must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );

        let forwarded_https = Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "127.0.0.1:4111")
            .header("x-forwarded-proto", "https")
            .header("origin", "https://127.0.0.1:4111")
            .body(Body::empty())
            .expect("valid forwarded request");
        assert!(
            response(&forwarded_https).is_none(),
            "a trusted forwarded HTTPS scheme must be compared to Origin"
        );
    }

    #[test]
    fn browser_read_proof_is_limited_to_the_three_reported_routes() {
        let read = |method: &str, path: &str| {
            Request::builder()
                .method(method)
                .uri(path)
                .header("host", "127.0.0.1:4111")
                .header("sec-fetch-site", "same-origin")
                .body(Body::empty())
                .expect("valid request")
        };
        for tail in ["run-queue", "session-rows", "work-items"] {
            let path = format!("{PROJECT}/{tail}");
            assert!(local_read(&read("GET", &path)), "GET {path}");
            assert!(local_read(&read("HEAD", &path)), "HEAD {path}");
        }
        for path in [
            format!("{PROJECT}/work-items/activity"),
            format!("{PROJECT}/work-items/filter-options"),
            format!("{PROJECT}/work-items/starters"),
            format!("{PROJECT}/work-items/{PROJECT}/automation-runs"),
            format!("{PROJECT}/session-activity"),
            format!("{PROJECT}/run-queue/extra"),
            format!("{PROJECT}/source-control-connections"),
            format!("{PROJECT}/health/thresholds"),
            format!("{PROJECT}/environment"),
            format!("{PROJECT}/intake-routes"),
            "/web/config/om".to_owned(),
            "/web/config/default-model".to_owned(),
            "/web/config/models".to_owned(),
            "/web/config/providers".to_owned(),
            "/web/workspace/file?workspacePath=/etc&path=passwd".to_owned(),
            "/web/github/pat".to_owned(),
            "/api/observability/capabilities".to_owned(),
            "/api/agent-controller/code/active-runs".to_owned(),
        ] {
            assert!(!local_read(&read("GET", &path)), "GET {path}");
        }
        let write = format!("{PROJECT}/work-items");
        assert!(!local_read(&read("POST", &write)), "POST {write}");
        let mutation = format!("{PROJECT}/run-queue");
        assert!(!local_read(&read("POST", &mutation)), "POST {mutation}");
    }

    #[test]
    fn browser_read_proof_rejects_non_loopback_and_forwarded_requests() {
        let read = |host: &str, extra: &[(&str, &str)]| {
            let mut request = Request::builder()
                .method("GET")
                .uri(format!("{PROJECT}/run-queue"))
                .header("host", host)
                .header("sec-fetch-site", "same-origin");
            for (name, value) in extra {
                request = request.header(*name, *value);
            }
            request.body(Body::empty()).expect("valid request")
        };
        assert!(local_read(&read("localhost:4111", &[])));
        assert!(local_read(&read("[::1]:4111", &[])));
        for request in [
            read("example.com:4111", &[]),
            read("127.0.0.1.example:4111", &[]),
            read("192.168.1.10:4111", &[]),
            read("[::2]:4111", &[]),
            read("127.0.0.1:4111", &[("host", "example.com")]),
            read("127.0.0.1:4111", &[("x-forwarded-proto", "https")]),
            read("127.0.0.1:4111", &[("x-forwarded-host", "example.com")]),
            read("127.0.0.1:4111", &[("forwarded", "host=example.com")]),
        ] {
            assert!(!local_read(&request), "{request:?}");
        }
    }

    #[test]
    fn browser_read_proof_rejects_an_absolute_https_uri() {
        let request = Request::builder()
            .method("GET")
            .uri(format!("https://127.0.0.1:4111{PROJECT}/run-queue"))
            .header("host", "127.0.0.1:4111")
            .header("sec-fetch-site", "same-origin")
            .body(Body::empty())
            .expect("valid request");
        assert!(!local_read(&request));
    }

    #[test]
    fn browser_read_proof_requires_full_local_request_when_origin_is_present() {
        let read = |origin: Option<&str>| {
            let mut request = Request::builder()
                .method("GET")
                .uri(format!("{PROJECT}/session-rows"))
                .header("host", "127.0.0.1:4111")
                .header("sec-fetch-site", "same-origin");
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            request.body(Body::empty()).expect("valid request")
        };
        assert!(local_read(&read(Some("http://127.0.0.1:4111"))));
        for origin in [
            "http://127.0.0.1:4112",
            "http://localhost:4111",
            "https://127.0.0.1:4111",
            "https://example.com",
            "null",
        ] {
            assert!(!local_read(&read(Some(origin))), "{origin}");
        }
        let mut missing_fetch = read(Some("http://127.0.0.1:4111"));
        missing_fetch.headers_mut().remove("sec-fetch-site");
        assert!(!local_read(&missing_fetch));
        let forwarded = Request::builder()
            .method("GET")
            .uri(format!("{PROJECT}/session-rows"))
            .header("host", "127.0.0.1:4111")
            .header("sec-fetch-site", "same-origin")
            .header("origin", "https://127.0.0.1:4111")
            .header("x-forwarded-proto", "https")
            .body(Body::empty())
            .expect("valid request");
        assert!(local_read(&forwarded));
        let mut mismatched = forwarded;
        mismatched
            .headers_mut()
            .insert("origin", "http://127.0.0.1:4111".parse().expect("origin"));
        assert!(!local_read(&mismatched));
        for (name, value) in [
            ("x-forwarded-host", "factory.example"),
            ("forwarded", "host=factory.example"),
        ] {
            let mut ambiguous = read(Some("http://127.0.0.1:4111"));
            ambiguous
                .headers_mut()
                .insert(name, value.parse().expect("forwarded header"));
            assert!(!local_read(&ambiguous), "{name}");
        }
    }

    #[test]
    fn private_factory_reads_require_a_local_origin_at_the_gate() {
        let project_skills = format!("{PROJECT}/skills");
        for (method, path) in [
            ("GET", "/web/config/default-model".to_owned()),
            ("GET", project_skills),
        ] {
            let remote_origin = request(method, &path, "127.0.0.1:4111", "https://example.com");
            assert_eq!(
                response(&remote_origin)
                    .expect("foreign Origin must be rejected")
                    .status(),
                StatusCode::UNAUTHORIZED
            );
            assert!(response(&local(method, &path)).is_none());
        }
    }
}
