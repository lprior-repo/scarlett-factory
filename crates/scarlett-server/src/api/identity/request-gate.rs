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
    #[cfg(target_os = "linux")]
    Route { path: "/web/gitlab/projects/{id}/push", methods: &["POST"] },
    Route { path: "/web/gitlab/projects/{id}/pr", methods: &["POST"] },
    Route { path: "/web/gitlab/projects/{id}/prs/{number}", methods: &["GET", "PATCH"] },
    Route { path: "/web/gitlab/projects/{id}/prs/{number}/merge", methods: &["POST"] },
    Route { path: "/web/gitlab/projects/{id}/prs/{number}/discussions", methods: &["GET", "POST"] },
    Route { path: "/web/gitlab/projects/{id}/prs/{number}/pipelines", methods: &["GET", "POST"] },
    Route { path: "/web/gitlab/projects/{id}/pipelines/{pipeline}/jobs", methods: &["GET"] },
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

const CONTRACT_ROUTES: &[Route] = include!("request-gate-contract-routes.rs");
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
    if !production_local_request(&*request) {
        return Some(unauthorized(RouteAuth::Standard, request.headers()));
    }
    *request.method_mut() = Method::GET;
    None
}

pub(super) fn response(request: &Request) -> Option<Response> {
    if request.method() == Method::OPTIONS {
        return Some(super::health::options(request.headers()));
    }
    if request.headers().get_all(header::ORIGIN).iter().count() > 1 {
        return Some(bad_request(request.headers()));
    }
    let path = request.uri().path();
    if install_path(path) {
        return install_gate(request);
    }
    if request.method() == Method::GET && matches!(path, "/auth/github/connect" | "/auth/github/callback") {
        return None;
    }
    if !local_host(request) && super::browser::ticketed_stream(request) {
        return None;
    }
    let method = request.method().as_str();
    let (first, allowed) = matching_routes(path, method);
    let Some(first) = first else {
        return unmatched(request);
    };
    if !browser_mutation_allowed(request) {
        return Some(bad_request(request.headers()));
    }
    let mode = auth_mode(allowed.unwrap_or(first).path, method);
    if !matches!(mode, RouteAuth::PublicReadOnly)
        && !production_local_request(request)
        && !(allowed.is_some() && local_browser_read(request))
    {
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
    if super::route_registry_api::should_serve_spa_fallback(
        request.method(),
        request.uri().path(),
        request.headers(),
    ) {
        return None;
    }
    Some(not_found(request))
}

fn install_path(raw: &str) -> bool {
    let decoded = crate::spa::percent_decode(raw)
        .map(|path| path.into_owned())
        .unwrap_or_else(|| raw.to_owned());
    let normalized = decoded.trim_start_matches('/');
    let normalized = format!("/{normalized}");
    let bare = normalized
        .strip_prefix("/dioxus")
        .map_or(normalized.as_str(), |rest| {
            if rest.is_empty() { "/" } else { rest }
        });
    bare == "/install" || bare.starts_with("/install/")
}

fn install_gate(request: &Request) -> Option<Response> {
    if !browser_mutation_allowed(request) {
        return Some(bad_request(request.headers()));
    }
    let denied = || Some(unauthorized(RouteAuth::Standard, request.headers()));
    // A remote client must not be able to rebound the installer onto a loopback
    // Host header. Reads on a configured public install URL remain allowed; the
    // handler still requires the install token or an unguessable callback state.
    if rejects_remote_loopback_impersonation(request) {
        return denied();
    }
    let read = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let origin = request.headers().get(header::ORIGIN);
    let request_origin = request_origin(request);
    if let Some(value) = origin {
        let Some(origin) = value
            .to_str()
            .ok()
            .and_then(|origin| url::Url::parse(origin).ok())
            .filter(valid_origin)
        else {
            // Includes Origin: null, non-http schemes and malformed values.
            return denied();
        };
        let same_origin = request_origin.as_ref().is_some_and(|expected| {
            origin.scheme() == expected.scheme()
                && origin.host_str() == expected.host_str()
                && origin.port_or_known_default() == expected.port_or_known_default()
        });
        if !same_origin {
            return denied();
        }
        // A loopback Host reached over a remote connection is DNS rebinding, and a
        // proxied deployment must present x-forwarded-proto so the Origin matches.
        if !read && local_host(request) && !crate::connection_metadata::local_operator(request) {
            return denied();
        }
    } else if !read {
        // Origin-less writes must come from same-origin fetch metadata or carry an
        // explicit credential header. The URL query token is deliberately not enough.
        let same_origin_fetch = request
            .headers()
            .get("Sec-Fetch-Site")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|site| matches!(site, "same-origin" | "none"));
        let credential = request.headers().contains_key("x-install-token")
            || request.headers().contains_key(header::AUTHORIZATION);
        if !same_origin_fetch && !credential {
            return denied();
        }
        if !crate::connection_metadata::local_operator(request) || !local_host(request) {
            return denied();
        }
    }
    None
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
    if exempt || production_local_request(request) {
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
        _ => RouteAuth::Standard,
    }
}

pub(super) fn local_host<'a>(view: impl Into<crate::request_view::RequestView<'a>>) -> bool {
    let Some(request_origin) = request_origin(view) else {
        return false;
    };
    request_origin.host_str().is_some_and(loopback)
}

const BROWSER_READ_PATHS: &[&str] = &[
    "/auth/gitlab/connect",
    "/web/gitlab/status",
    "/web/gitlab/projects",
    "/web/gitlab/issues/{issue_id}",
    "/web/gitlab/subscriptions",
    "/web/gitlab/projects/{id}/prs/{number}",
    "/web/gitlab/projects/{id}/prs/{number}/discussions",
    "/web/gitlab/projects/{id}/prs/{number}/pipelines",
    "/web/gitlab/projects/{id}/pipelines/{pipeline}/jobs",
    "/web/factory/projects/{id}/run-queue",
    "/web/factory/projects/{id}/session-rows",
    "/web/factory/projects/{id}/work-items",
    "/web/factory/projects/{id}/audit",
    "/web/factory/projects/{id}/attention",
    "/web/factory/projects/{id}/health/thresholds",
    "/web/factory/projects/{id}/metrics",
    "/web/factory/projects/{id}/daily",
    "/web/factory/projects/{id}/review-decisions",
    "/web/factory/projects/{id}/fleet",
    "/web/factory/projects/{id}/capacity-holds",
    "/web/factory/projects/{id}/routing-review",
    "/web/factory/projects/{id}/events",
    "/web/factory/projects/{id}/interviews",
    "/web/factory/projects/{id}/goals/roadmap",
    "/web/factory/projects/{id}/spec-trace",
    "/web/factory/projects/{id}/goals",
    "/web/verification",
];
const FORWARDED_HEADERS: &[&str] = &[
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
];

pub(super) fn local_read(request: &Request) -> bool {
    if FORWARDED_HEADERS
        .iter()
        .any(|name| request.headers().contains_key(*name))
    {
        return false;
    }
    if browser_read_route(request.into()) && request.headers().contains_key("sec-fetch-site") {
        browser_read(request)
    } else {
        local_request(request)
    }
}

pub(super) fn local_browser_read(request: &Request) -> bool {
    crate::connection_metadata::local_operator(request) && browser_read(request)
}

pub(super) fn browser_read<'a>(view: impl Into<crate::request_view::RequestView<'a>>) -> bool {
    let view = view.into();
    if !browser_read_route(view) || !browser_fetch_proof_headers(view.headers) {
        return false;
    }
    if view.headers.contains_key(header::ORIGIN) {
        return local_request(view);
    }
    direct_loopback_read_view(view)
}

pub(super) fn browser_api_read(request: &Request) -> bool {
    browser_api_read_view(request.method(), request.into())
}

fn browser_read_route(view: crate::request_view::RequestView<'_>) -> bool {
    matches!(view.method, &Method::GET | &Method::HEAD)
        && BROWSER_READ_PATHS
            .iter()
            .any(|pattern| raw_route_matches(pattern, view.uri.path()))
}

fn browser_fetch_proof_headers(headers: &axum::http::HeaderMap) -> bool {
    let mut sites = headers.get_all("sec-fetch-site").iter();
    matches!(sites.next(), Some(site) if site.as_bytes() == b"same-origin")
        && sites.next().is_none()
        && !FORWARDED_HEADERS
            .iter()
            .any(|name| headers.contains_key(*name))
}

pub(super) fn browser_api_read_view(
    method: &Method,
    view: crate::request_view::RequestView<'_>,
) -> bool {
    if *method != Method::GET
        || !view.uri.path().starts_with("/api/")
        || !browser_fetch_proof_headers(view.headers)
    {
        return false;
    }
    if view.headers.contains_key(header::ORIGIN) {
        return local_request(view);
    }
    direct_loopback_read_view(view)
}

fn direct_loopback_read_view(view: crate::request_view::RequestView<'_>) -> bool {
    let mut hosts = view.headers.get_all(header::HOST).iter();
    let Some(host) = hosts.next().and_then(|host| host.to_str().ok()) else {
        return false;
    };
    if hosts.next().is_some() || view.uri.scheme_str().is_some_and(|scheme| scheme != "http") {
        return false;
    }
    let Some(authority) = http_authority(host) else {
        return false;
    };
    if view.uri.authority().is_some_and(|uri| uri != &authority) {
        return false;
    }
    loopback(authority.host())
}

fn raw_route_matches(pattern: &str, path: &str) -> bool {
    let mut patterns = pattern.split('/');
    let mut paths = path.split('/');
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

fn http_authority(host: &str) -> Option<axum::http::uri::Authority> {
    let authority = host.parse::<axum::http::uri::Authority>().ok()?;
    let url = url::Url::parse(&format!("http://{authority}")).ok()?;
    valid_origin(&url).then_some(authority)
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
        Some("diagram" | "replay") => segments.next().is_none(),
        Some(_) => false,
    }
}

fn production_local_request(request: &Request) -> bool {
    request
        .extensions()
        .get::<super::contract::principal::ApiPrincipal>()
        .is_some()
        || crate::connection_metadata::local_operator(request) && local_request(request)
}

pub(super) fn rejects_remote_loopback_impersonation(request: &Request) -> bool {
    request
        .extensions()
        .get::<super::contract::principal::ApiPrincipal>()
        .is_none()
        && local_host(request)
        && !crate::connection_metadata::local_operator(request)
}

pub(super) fn local_request<'a>(view: impl Into<crate::request_view::RequestView<'a>>) -> bool {
    let view = view.into();
    if view
        .extensions
        .get::<super::contract::principal::ApiPrincipal>()
        .is_some()
    {
        return true;
    }
    if !local_host(view) {
        return false;
    }
    let mut origins = view.headers.get_all(header::ORIGIN).iter();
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
    let Some(request_origin) = request_origin(view) else {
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

fn request_origin<'a>(view: impl Into<crate::request_view::RequestView<'a>>) -> Option<url::Url> {
    let view = view.into();
    let scheme = match view.uri.scheme_str() {
        Some(scheme @ ("http" | "https")) => scheme,
        Some(_) => return None,
        None => match view.headers.get("x-forwarded-proto") {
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
    let authority = view
        .uri
        .authority()
        .map(|authority| authority.as_str())
        .or_else(|| view.headers.get(header::HOST)?.to_str().ok())?;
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
    let mut paths = path
        .split('/')
        .map(|segment| crate::spa::percent_decode(segment).unwrap_or(Cow::Borrowed(segment)));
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
    super::health::add_cors(headers, response);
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
#[path = "request-gate-browser-tests.rs"]
mod browser_read_tests;

#[cfg(test)]
mod tests {
    use super::{install_path, matching_routes, response};
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{Method, StatusCode};
    use std::net::{IpAddr, SocketAddr};

    use crate::connection_metadata::ConnectionMetadata;

    fn local(method: &str, path: &str) -> Request {
        request(method, path, "127.0.0.1:4111", "http://127.0.0.1:4111")
    }

    fn request(method: &str, path: &str, host: &str, origin: &str) -> Request {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header("host", host)
            .header("origin", origin)
            .body(Body::empty())
            .expect("valid request");
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        request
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
            .extension(crate::connection_metadata::loopback())
            .method("POST")
            .uri(path)
            .header("host", "127.0.0.1:4111")
            .header("x-forwarded-proto", "https")
            .header("origin", "https://127.0.0.1:4111")
            .body(Body::empty())
            .expect("valid forwarded request");
        assert_eq!(
            response(&forwarded_https)
                .expect("forwarded HTTPS must be refused")
                .status(),
            StatusCode::UNAUTHORIZED,
            "forwarded headers must never authorize a login-free local request"
        );
    }

    #[test]
    fn remote_peer_cannot_spoof_a_loopback_host_and_origin() {
        let mut request = local("POST", "/web/config/custom-providers");
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::from([192, 0, 2, 1]), 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        assert_eq!(
            response(&request)
                .expect("remote peer must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn remote_loopback_host_is_rejected_before_public_non_api_dispatch() {
        let mut request = local("GET", "/");
        request.extensions_mut().insert(ConnectionMetadata::new(
            SocketAddr::new(IpAddr::from([192, 0, 2, 1]), 12345),
            SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
        ));
        assert!(super::rejects_remote_loopback_impersonation(&request));
        request
            .extensions_mut()
            .insert(super::super::contract::principal::ApiPrincipal::local(
                Vec::new(),
                None,
            ));
        assert!(!super::rejects_remote_loopback_impersonation(&request));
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

    #[test]
    fn install_routes_allow_browser_navigation_without_origin() {
        for (method, path) in [
            ("GET", "/install"),
            ("GET", "/install/session"),
            ("GET", "/install/github/app/redirect?state=nonce&code=code"),
        ] {
            let mut navigation = local(method, path);
            navigation.headers_mut().remove("origin");
            navigation
                .headers_mut()
                .insert("sec-fetch-site", "none".parse().expect("valid header"));
            navigation.headers_mut().insert(
                "accept",
                "text/html,application/xhtml+xml"
                    .parse()
                    .expect("valid header"),
            );
            assert!(
                response(&navigation).is_none(),
                "{method} {path} must reach the install handler without Origin"
            );
        }
        let mut session = local("GET", "/install/session");
        session.headers_mut().remove("origin");
        session.headers_mut().insert(
            "sec-fetch-site",
            "same-origin".parse().expect("valid header"),
        );
        assert!(response(&session).is_none());
    }

    #[test]
    fn install_routes_allow_same_origin_and_public_canonical_hosts() {
        let same_origin = local("PUT", "/install/server");
        assert!(response(&same_origin).is_none());
        let mut public = request(
            "GET",
            "/install/github/app/redirect?state=nonce&code=code",
            "install.example.com",
            "https://install.example.com",
        );
        public.headers_mut().insert(
            "x-forwarded-proto",
            "https".parse().expect("valid header"),
        );
        assert!(response(&public).is_none());
    }

    #[test]
    fn install_gate_covers_encoded_duplicate_slash_and_dot_segment_paths() {
        for path in [
            "/%69nstall/session",
            "//install/session",
            "/install/session/",
            "/install/../web/factory/projects",
        ] {
            let request = request("PUT", path, "127.0.0.1:4111", "https://attacker.example");
            assert!(
                response(&request).is_some(),
                "{path} must not bypass the installer gate"
            );
        }
        assert!(!install_path("/web/factory/projects"));
        assert!(install_path("/%69nstall/session"));
        assert!(install_path("//install/session"));
    }

    #[test]
    fn install_gate_covers_dioxus_prefixed_installer_pages() {
        for path in [
            "/dioxus/install",
            "/dioxus/install/server",
            "/dioxus/%69nstall/session",
            "//dioxus/install",
        ] {
            assert!(install_path(path), "{path} must reach the installer gate");
        }
        assert!(!install_path("/dioxus/web/factory/projects"));
        assert!(!install_path("/dioxusx/install"));
        let mut navigation = local("GET", "/dioxus/install?token=secret");
        navigation.headers_mut().remove("origin");
        assert!(
            response(&navigation).is_none(),
            "installer page navigations must not be redirected to signin"
        );
    }

    #[test]
    fn install_gate_rejects_null_malformed_and_foreign_origins() {
        for origin in [
            "null",
            "file:///etc/passwd",
            "https://attacker.example/path",
            "not a url",
        ] {
            for (method, path) in [
                ("GET", "/install"),
                ("GET", "/install/session"),
                ("PUT", "/install/server"),
                ("POST", "/install/llm/test"),
                ("GET", "/install/github/app/redirect?state=nonce&code=code"),
            ] {
                let request = request(method, path, "127.0.0.1:4111", origin);
                assert_eq!(
                    response(&request)
                        .unwrap_or_else(|| panic!(
                            "{method} {path} Origin {origin} must be rejected"
                        ))
                        .status(),
                    StatusCode::UNAUTHORIZED,
                    "{method} {path} Origin {origin}"
                );
            }
        }
    }

    #[test]
    fn install_gate_requires_fetch_metadata_or_credential_for_originless_writes() {
        let mut write = local("PUT", "/install/server");
        write.headers_mut().remove("origin");
        assert_eq!(
            response(&write)
                .expect("originless write must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
        write.headers_mut().insert(
            "sec-fetch-site",
            "same-origin".parse().expect("valid header"),
        );
        assert!(response(&write).is_none());
        let mut write = local("POST", "/install/llm/test");
        write.headers_mut().remove("origin");
        write
            .headers_mut()
            .insert("x-install-token", "secret".parse().expect("valid header"));
        assert!(response(&write).is_none());
        let mut query_only = local("PUT", "/install/server?token=secret");
        query_only.headers_mut().remove("origin");
        assert_eq!(
            response(&query_only)
                .expect("query token must not authorize an originless write")
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn install_gate_rejects_remote_loopback_host_rebinding() {
        let rebound = |method: Method| {
            let mut request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri("/install/server")
                .header("host", "127.0.0.1:4111")
                .header("origin", "http://127.0.0.1:4111")
                .body(Body::empty())
                .expect("valid request");
            request.extensions_mut().insert(ConnectionMetadata::new(
                SocketAddr::new(IpAddr::from([203, 0, 113, 9]), 12345),
                SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 4111),
            ));
            request
        };
        assert_eq!(
            response(&rebound(Method::PUT))
                .expect("remote loopback rebound must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            response(&rebound(Method::GET))
                .expect("remote loopback rebound GET must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn install_routes_reject_foreign_origins_and_cross_site_mutations() {
        let foreign = request(
            "PUT",
            "/install/server",
            "127.0.0.1:4111",
            "https://attacker.example",
        );
        assert_eq!(
            response(&foreign)
                .expect("foreign Origin must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let mut cross_site = local("PUT", "/install/server");
        cross_site.headers_mut().insert(
            "sec-fetch-site",
            "cross-site".parse().expect("valid header"),
        );
        assert_eq!(
            response(&cross_site)
                .expect("cross-site mutation must be rejected")
                .status(),
            StatusCode::BAD_REQUEST
        );
        let mut callback = local("GET", "/install/github/app/redirect?state=nonce&code=code");
        callback.headers_mut().insert(
            "origin",
            "https://attacker.example".parse().expect("valid header"),
        );
        assert_eq!(
            response(&callback)
                .expect("foreign callback Origin must be rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
}
