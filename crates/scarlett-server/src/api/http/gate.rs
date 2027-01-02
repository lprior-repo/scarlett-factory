use std::time::Duration;

use axum::{
    body::{Body, HttpBody, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use jiff::Timestamp;
use serde_json::json;
use sqlx::PgPool;

use super::contract::error::ApiError;
use super::contract::principal::ApiPrincipal;
use super::contract::project::ProjectScope;
use super::contract::request_id::{self, RequestId};

pub(super) const DEFAULT_BODY_LIMIT: usize = 4_718_592;
const OBSERVABILITY_BODY_LIMIT: usize = 262_144;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const EXPOSE_HEADERS: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");
const ALLOW_METHODS: HeaderValue = HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS");
const ALLOW_HEADERS: HeaderValue = HeaderValue::from_static(
    "Content-Type,Authorization,X-Scarlett-Project,x-scarlett-client-type,x-scarlett-dev-playground,x-scarlett-thread,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
);

pub(crate) async fn handle(mut request: Request, next: Next) -> Response {
    if !is_api_path(request.uri().path()) || request.uri().path() == "/api/mcp/server-card" {
        return next.run(request).await;
    }
    let decoded = super::contract::DecodedPath::new(super::stored_agents::hono_routed_path(
        request.uri().path(),
    ));
    request.extensions_mut().insert(decoded);
    let request_id = RequestId::new();
    request.extensions_mut().insert(request_id);
    let is_head = request.method() == Method::HEAD;
    let original_method = request.method().clone();
    if is_head {
        *request.method_mut() = Method::GET;
    }
    let is_options = request.method() == Method::OPTIONS;
    let headers = request.headers().clone();
    let path = request.uri().path().to_owned();
    let challenge = mcp_path(&path).then(|| super::builtin_mcp::challenge(&request));
    let public = is_public_route(&original_method, &path);
    let host_global = is_host_global_route(&original_method, &path);
    let auth_fallback = path.starts_with("/api/auth/")
        && path != "/api/auth/permission-patterns"
        && !path.starts_with("/api/auth/roles/");
    if let Some(refusal) = super::run_api::terminal::foreign_origin(&request)
        .or_else(|| super::contract::agent_api::voice_origin_refusal(&request))
        .or_else(|| super::router::signed_browser_origin_refused(&request).then(|| {
            error_response(&path, ApiError::new(StatusCode::FORBIDDEN, "Origin is not allowed."), Some(request_id))
        }))
    {
        let mut response = apply_cors(&headers, refusal, is_options);
        if let Ok(value) = HeaderValue::from_str(&request_id.render()) {
            response.headers_mut().insert(request_id::HEADER, value);
        }
        return if is_head {
            head_response(response)
        } else {
            response
        };
    }
    if (public || host_global)
        && !has_explicit_credential(&request)
        && super::request_gate::rejects_remote_loopback_impersonation(&request)
    {
        let mut response = apply_cors(
            &headers,
            error_response(&path, ApiError::unauthorized(), Some(request_id)),
            is_options,
        );
        if let Ok(value) = HeaderValue::from_str(&request_id.render()) {
            response.headers_mut().insert(request_id::HEADER, value);
        }
        return if is_head {
            head_response(response)
        } else {
            response
        };
    }
    let attached = request.extensions().get::<ApiPrincipal>().cloned();
    let mcp = mcp_path(&path);
    let resolved = attached.is_some()
        && !mcp
        && (public || host_global || auth_fallback || request.extensions().get::<ProjectScope>().is_some());
    let credential_less_public = (public || auth_fallback
        || is_credential_less_host_global_route(&path))
        && attached.is_none()
        && !has_explicit_credential(&request);
    let attached_error = if is_options {
        None
    } else {
        attached.as_ref().and_then(|principal| {
            principal
                .confine_worker_dispatch(&original_method, &path)
                .err()
        })
    };
    let mut response = if let Some(error) = attached_error {
        error_response(&path, error, Some(request_id))
    } else if is_options || credential_less_public || resolved {
        match tokio::time::timeout(REQUEST_TIMEOUT, dispatch(request, next)).await {
            Ok(response) => response,
            Err(_) => error_response(
                &path,
                ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Gateway Timeout"),
                Some(request_id),
            ),
        }
    } else {
        match authenticate(request, &original_method, &path, public, host_global || auth_fallback).await {
            Ok(request) => {
                match tokio::time::timeout(REQUEST_TIMEOUT, dispatch(request, next)).await {
                    Ok(response) => response,
                    Err(_) => error_response(
                        &path,
                        ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Gateway Timeout"),
                        Some(request_id),
                    ),
                }
            }
            Err(error) => error_response(&path, error, Some(request_id)),
        }
    };
    if let Some(challenge) = challenge
        && response.status() == StatusCode::UNAUTHORIZED
    {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge);
    }
    if let Ok(value) = HeaderValue::from_str(&request_id.render()) {
        response.headers_mut().insert(request_id::HEADER, value);
    }
    if is_head {
        response = head_response(response);
    }
    apply_cors(&headers, response, is_options)
}

async fn authenticate(
    mut request: Request,
    method: &Method,
    path: &str,
    public: bool,
    host_global: bool,
) -> Result<Request, ApiError> {
    let pool = request_pool(&request)?;
    authenticate_with_pool(&mut request, &pool, method, path, public, host_global).await?;
    Ok(request)
}

fn request_pool(request: &Request) -> Result<PgPool, ApiError> {
    request
        .extensions()
        .get::<super::ProjectReads>()
        .map(|projects| projects.pool.clone())
        .or_else(|| request.extensions().get::<PgPool>().cloned())
        .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Project lookup failed"))
}

pub(crate) async fn authenticate_with_pool(
    request: &mut Request,
    pool: &PgPool,
    method: &Method,
    path: &str,
    public: bool,
    host_global: bool,
) -> Result<(), ApiError> {
    let method = method.clone();
    let path = path.to_owned();
    if method == Method::GET && !request.headers().contains_key(ProjectScope::HEADER)
        && let Some(diagram) = path.strip_prefix("/api/flow/").and_then(|p| p.strip_suffix("/diagram"))
        && let Some((project, run)) = diagram.split_once("/runs/")
        && uuid::Uuid::parse_str(project).is_ok_and(|id| id.to_string() == project)
        && uuid::Uuid::parse_str(run).is_ok_and(|id| id.to_string() == run)
        && let Ok(header) = HeaderValue::from_str(project)
    {
        request.headers_mut().insert(ProjectScope::HEADER, header);
    }
    let headers = request.headers().clone();
    let view = crate::request_view::RequestView::from(&*request);
    let input = super::contract::principal::ResolveInput::extract_view(view);
    let configured = super::builtin_mcp::configured(view);
    let operator_server = request
        .extensions()
        .get::<std::sync::Arc<super::builtin_mcp::Server>>()
        .cloned();
    let voice = &super::contract::agent_api::VOICE_SESSION;
    let websocket = (super::run_api::terminal::registered(&method, &path)
        && !super::run_api::terminal::preflight(request))
        || (method.as_str() == voice.method && super::contract::path_matches(voice.path, &path));
    let now = Timestamp::now();
    if mcp_path(&path) {
        let principal = if operator_transport_path(&path) {
            match operator_server
                .map(|server| super::builtin_mcp::operator_principal(headers, server, pool))
            {
                Some(future) => match future.await? {
                    Some(principal) => principal,
                    None => resolve_mcp_principal(pool, input, !configured).await?,
                },
                None => resolve_mcp_principal(pool, input, !configured).await?,
            }
        } else {
            resolve_mcp_principal(pool, input, false).await?
        };
        principal.confine_worker_dispatch(&method, &path)?;
        request.extensions_mut().insert(principal);
        return Ok(());
    }
    if !public && !host_global {
        let (principal, scope) = if websocket {
            super::contract::authorize_websocket_with(
                pool,
                input,
                now,
                method.clone(),
                path.clone(),
                headers,
            )
            .await?
        } else {
            super::contract::authorize_with(pool, input, now, method.clone(), path.clone(), headers)
                .await?
        };
        request.extensions_mut().insert(
            super::contract::agent_api::stored_scope::StoredScope::new(
                scope.org_id(),
                scope.project_id(),
                principal.user_id(),
            ),
        );
        request.extensions_mut().insert(scope);
        request.extensions_mut().insert(principal);
        return Ok(());
    }
    let principal = ApiPrincipal::resolve_input(pool, input, now).await?;
    principal.confine_worker_dispatch(&method, &path)?;
    request.extensions_mut().insert(principal);
    Ok(())
}

fn has_explicit_credential(request: &Request) -> bool {
    super::contract::principal::has_explicit_credential(request)
}

fn mcp_path(path: &str) -> bool {
    let path = super::stored_agents::hono_routed_path(path);
    path == "/api/mcp" || path.starts_with("/api/mcp/")
}

fn operator_transport_path(path: &str) -> bool {
    let path = super::stored_agents::hono_routed_path(path);
    matches!(
        path.as_str(),
        "/api/mcp" | "/api/mcp/scarlett/mcp" | "/api/mcp/scarlett/sse" | "/api/mcp/scarlett/messages"
    )
}

async fn resolve_mcp_principal(
    pool: &PgPool,
    input: super::contract::principal::ResolveInput,
    allow_loopback: bool,
) -> Result<ApiPrincipal, ApiError> {
    use super::contract::principal::PrincipalKind;

    let principal = ApiPrincipal::resolve_input(pool, input, Timestamp::now()).await?;
    let allowed = match principal.kind() {
        PrincipalKind::Session { .. }
        | PrincipalKind::Token { .. }
        | PrincipalKind::Worker { .. } => true,
        PrincipalKind::Local => allow_loopback,
        PrincipalKind::Operator => false,
    };
    if !allowed {
        return Err(ApiError::unauthorized());
    }
    Ok(principal)
}

fn error_response(path: &str, error: ApiError, request_id: Option<RequestId>) -> Response {
    let agent_api_v1 = ["/api/v1/responses", "/api/v1/conversations"]
        .iter()
        .any(|prefix| {
            path.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
    if path.starts_with("/api/v1/") && !agent_api_v1 {
        error.encode_run_api(request_id)
    } else {
        error.encode_agent_api()
    }
}

fn is_host_global_route(method: &Method, path: &str) -> bool {
    is_credential_less_host_global_route(path)
        || (method == Method::GET
            && matches!(
                path,
                "/api/v1/attach"
                    | "/api/v1/settings"
                    | "/api/v1/system/integrations"
                    | "/api/v1/system/resources"
            ))
}

fn is_credential_less_host_global_route(path: &str) -> bool {
    matches!(path, "/api/openapi.json" | "/api/system/api-schema" | "/api/system/packages")
}

fn browser_workflow_catalog_read(request: &Request) -> bool {
    if request.method() != Method::GET
        || request.uri().path() != "/api/workflows"
        || !matches!(
            request.uri().query(),
            Some("partial=true" | "partial=true&")
        )
        || request.headers().contains_key(header::ORIGIN)
    {
        return false;
    }
    let mut sites = request.headers().get_all("sec-fetch-site").iter();
    matches!(sites.next(), Some(site) if site.as_bytes() == b"same-origin")
        && sites.next().is_none()
        && super::request_gate::local_host(request)
}

fn head_response(response: Response) -> Response {
    let (mut parts, body) = response.into_parts();
    if body.size_hint().exact().is_none() {
        parts
            .headers
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, super::router::head_body())
}

async fn dispatch(request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS {
        return StatusCode::NO_CONTENT.into_response();
    }
    let limit = {
        let decoded;
        let path = match request
            .extensions()
            .get::<super::contract::DecodedPath<'static>>()
        {
            Some(path) => path,
            None => {
                decoded = super::contract::DecodedPath::new(
                    super::stored_agents::hono_routed_path(request.uri().path()),
                );
                &decoded
            }
        };
        if !registered_method_decoded(request.method(), path) {
            let allowed = super::route_registry_api::allowed_methods_decoded(path);
            return if allowed.is_empty() {
                not_found()
            } else {
                (
                    StatusCode::METHOD_NOT_ALLOWED,
                    [(header::ALLOW, allowed.join(","))],
                )
                    .into_response()
            };
        }
        body_limit_decoded(request.method(), path)
    };
    if let Some(limit) = limit {
        let too_large = || {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                axum::Json(json!({"error":"Request body too large"})),
            )
                .into_response()
        };
        let (parts, body) = request.into_parts();
        if body.size_hint().lower() > limit as u64 {
            return too_large();
        }
        let Ok(bytes) = to_bytes(body, limit).await else {
            return too_large();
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

fn is_public_route(method: &Method, path: &str) -> bool {
    match *method {
        Method::GET => matches!(
            path,
            "/api"
                | "/api/auth/capabilities"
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
                    | "/api/v1/webhooks/github"
            )
        }
        _ => false,
    }
}

fn registered_method_decoded(method: &Method, path: &super::contract::DecodedPath) -> bool {
    super::route_registry_api::is_registered_decoded(method, path)
        || (method == Method::HEAD
            && super::route_registry_api::is_registered_decoded(&Method::GET, path))
}

#[cfg(test)]
fn body_limit(method: &Method, path: &str) -> Option<usize> {
    body_limit_decoded(method, &super::contract::DecodedPath::borrowed(path))
}

fn body_limit_decoded(method: &Method, path: &super::contract::DecodedPath) -> Option<usize> {
    if !matches!(
        method,
        &Method::POST | &Method::PUT | &Method::PATCH | &Method::DELETE
    ) {
        return None;
    }
    if let Some(operation) = super::contract::find_decoded(method, path) {
        return Some(operation.body_limit);
    }
    let limited_observability_route = matches!(
        path.raw(),
        "/api/observability/traces/delete"
            | "/api/observability/traces/score"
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

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, HttpBody},
        extract::Request,
        http::{HeaderValue, header},
        response::Response,
    };

    use super::{DEFAULT_BODY_LIMIT, OBSERVABILITY_BODY_LIMIT, body_limit, head_response};
    use axum::http::Method;

    async fn catalog_request(
        method: &str,
        path: &str,
        host: &str,
        origins: &[&str],
        sites: &[&str],
    ) -> Result<Response, Box<dyn std::error::Error>> {
        use axum::{Router, extract::Request, http::StatusCode, middleware, routing::any};
        use tower::ServiceExt;

        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header("host", host);
        for origin in origins {
            request = request.header(header::ORIGIN, *origin);
        }
        for site in sites {
            request = request.header("sec-fetch-site", *site);
        }
        let response = Router::new()
            .route(
                "/api/workflows",
                any(|| async { (StatusCode::OK, "catalog reached") }),
            )
            .route(
                "/api/workflows/{*rest}",
                any(|| async { (StatusCode::OK, "other reached") }),
            )
            .route(
                "/api/flow/{*rest}",
                any(|| async { (StatusCode::OK, "native flow reached") }),
            )
            .layer(middleware::from_fn(super::handle))
            .layer(axum::Extension(sqlx::PgPool::connect_lazy(
                "postgres://unused",
            )?))
            .oneshot(with_legacy_principal(request.body(Body::empty())?))
            .await?;
        Ok(response)
    }

    fn with_legacy_principal(mut request: Request) -> Request {
        let local = super::super::request_gate::local_request(&request)
            || super::super::request_gate::native_flow_read(&request)
            || super::browser_workflow_catalog_read(&request);
        if local {
            request
                .extensions_mut()
                .insert(super::ApiPrincipal::local(Vec::new(), None));
            let project = super::ProjectScope::new("local", uuid::Uuid::nil());
            request.extensions_mut().insert(
                super::super::contract::agent_api::stored_scope::StoredScope::new(
                    project.org_id(),
                    project.project_id(),
                    "local",
                ),
            );
            request.extensions_mut().insert(project);
        }
        request
    }

    #[tokio::test]
    async fn browser_catalog_accepts_only_expected_query_spellings()
    -> Result<(), Box<dyn std::error::Error>> {
        for query in ["partial=true", "partial=true&"] {
            let response = catalog_request(
                "GET",
                &format!("/api/workflows?{query}"),
                "localhost:4111",
                &[],
                &["same-origin"],
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 64)
                    .await?
                    .as_ref(),
                b"catalog reached"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn browser_catalog_does_not_extend_methods_paths_or_queries()
    -> Result<(), Box<dyn std::error::Error>> {
        for path in [
            "/api/workflows",
            "/api/workflows?partial=false",
            "/api/workflows?partial=true&&",
            "/api/workflows?partial=true&partial=true",
            "/api/workflows?partial=true&other=1",
            "/api/workflows/?partial=true",
            "/api/workflows/example?partial=true",
            "/api/workflows/example/runs?partial=true",
            "/api/workflows?partial=%74rue",
        ] {
            let response =
                catalog_request("GET", path, "localhost:4111", &[], &["same-origin"]).await?;
            assert_eq!(
                response.status(),
                axum::http::StatusCode::BAD_REQUEST,
                "{path}"
            );
        }
        for method in ["HEAD", "POST", "PUT", "PATCH", "DELETE"] {
            let response = catalog_request(
                method,
                "/api/workflows?partial=true",
                "localhost:4111",
                &[],
                &["same-origin"],
            )
            .await?;
            let expected = if method == "HEAD" {
                axum::http::StatusCode::BAD_REQUEST
            } else {
                axum::http::StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected, "{method}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn browser_catalog_requires_unique_same_origin_metadata_and_local_host()
    -> Result<(), Box<dyn std::error::Error>> {
        for sites in [
            vec![],
            vec!["cross-site"],
            vec!["same-site"],
            vec!["none"],
            vec!["same-origin", "same-origin"],
        ] {
            let response = catalog_request(
                "GET",
                "/api/workflows?partial=true",
                "localhost:4111",
                &[],
                &sites,
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        let response = catalog_request(
            "GET",
            "/api/workflows?partial=true",
            "example.com",
            &[],
            &["same-origin"],
        )
        .await?;
        assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        Ok(())
    }

    #[tokio::test]
    async fn browser_catalog_preserves_explicit_origin_authorization()
    -> Result<(), Box<dyn std::error::Error>> {
        for sites in [vec![], vec!["same-origin"], vec!["cross-site"]] {
            let response = catalog_request(
                "GET",
                "/api/workflows?partial=true",
                "localhost:4111",
                &["http://localhost:4111"],
                &sites,
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
        }
        for origins in [
            vec!["https://example.com"],
            vec!["http://localhost:4112"],
            vec!["http://localhost:4111", "http://localhost:4111"],
        ] {
            let response = catalog_request(
                "GET",
                "/api/workflows?partial=true",
                "localhost:4111",
                &origins,
                &["same-origin"],
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_list_accepts_same_origin_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = catalog_request(
            "GET",
            "/api/flow/project-1/runs",
            "localhost:4111",
            &[],
            &["same-origin"],
        )
        .await?;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 64)
                .await?
                .as_ref(),
            b"native flow reached"
        );
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_list_requires_local_same_origin_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        for (host, sites) in [
            ("localhost:4111", vec![]),
            ("localhost:4111", vec!["same-site"]),
            ("localhost:4111", vec!["cross-site"]),
            ("localhost:4111", vec!["none"]),
            ("localhost:4111", vec!["same-origin", "same-origin"]),
            ("example.com", vec!["same-origin"]),
        ] {
            let response =
                catalog_request("GET", "/api/flow/project-1/runs", host, &[], &sites).await?;
            assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_metadata_exception_is_exact_and_get_only()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, path) in [
            ("HEAD", "/api/flow/project-1/runs"),
            ("POST", "/api/flow/project-1/runs"),
            ("GET", "/api/flow/project-1/runs/"),
            ("GET", "/api/flow//runs"),
            ("GET", "/api/flow/project.1/runs"),
            ("GET", "/api/flow/project-1/runs/run-1/cancel"),
            ("POST", "/api/flow/project-1/runs/run-1/cancel"),
            ("POST", "/api/flow/project-1/runs/run-1/answer"),
        ] {
            let response =
                catalog_request(method, path, "localhost:4111", &[], &["same-origin"]).await?;
            let expected = if matches!(method, "GET" | "HEAD") {
                axum::http::StatusCode::BAD_REQUEST
            } else {
                axum::http::StatusCode::UNAUTHORIZED
            };
            assert_eq!(response.status(), expected, "{method} {path}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_list_start_and_cancel_preserve_strict_origin_authorization()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, path) in [
            ("GET", "/api/flow/project-1/runs"),
            ("POST", "/api/flow/project-1/runs"),
            ("POST", "/api/flow/project-1/runs/run-1/cancel"),
            ("POST", "/api/flow/project-1/runs/run-1/answer"),
        ] {
            let response = catalog_request(
                method,
                path,
                "localhost:4111",
                &["http://localhost:4111"],
                &[],
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 64)
                    .await?
                    .as_ref(),
                b"native flow reached"
            );
            for origins in [
                vec!["https://example.com"],
                vec!["http://localhost:4112"],
                vec!["http://localhost:4111", "http://localhost:4111"],
            ] {
                let response =
                    catalog_request(method, path, "localhost:4111", &origins, &["same-origin"])
                        .await?;
                assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_registry_rejects_wrong_mutation_methods()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, path, allow) in [
            ("PUT", "/api/flow/project-1/runs", "GET,HEAD,POST"),
            ("PATCH", "/api/flow/project-1/runs", "GET,HEAD,POST"),
            ("DELETE", "/api/flow/project-1/runs", "GET,HEAD,POST"),
            ("POST", "/api/flow/project-1/runs/run-1", "GET,HEAD"),
            ("POST", "/api/flow/project-1/runs/run-1/extra", ""),
            ("GET", "/api/flow/project-1/runs/run-1/cancel", "POST"),
            ("DELETE", "/api/flow/project-1/runs/run-1/cancel", "POST"),
            ("PUT", "/api/flow/project-1/runs/run-1/cancel", "POST"),
            ("GET", "/api/flow/project-1/runs/run-1/answer", "POST"),
            ("DELETE", "/api/flow/project-1/runs/run-1/answer", "POST"),
            ("PUT", "/api/flow/project-1/runs/run-1/answer", "POST"),
            ("POST", "/api/flow/project-1/runs/run-1/answer/extra", ""),
        ] {
            let response = catalog_request(
                method,
                path,
                "localhost:4111",
                &["http://localhost:4111"],
                &[],
            )
            .await?;
            let expected = if allow.is_empty() {
                axum::http::StatusCode::NOT_FOUND
            } else {
                axum::http::StatusCode::METHOD_NOT_ALLOWED
            };
            assert_eq!(response.status(), expected, "{method} {path}");
            if !allow.is_empty() {
                assert_eq!(response.headers()[header::ALLOW], allow, "{method} {path}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_start_rejects_missing_origin() -> Result<(), Box<dyn std::error::Error>> {
        for sites in [vec![], vec!["same-origin"], vec!["cross-site"]] {
            let response = catalog_request(
                "POST",
                "/api/flow/project-1/runs",
                "localhost:4111",
                &[],
                &sites,
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_preview_requires_strict_origin() -> Result<(), Box<dyn std::error::Error>>
    {
        for origins in [
            vec![],
            vec!["https://example.com"],
            vec!["http://localhost:4112"],
            vec!["http://localhost:4111", "http://localhost:4111"],
        ] {
            let response = catalog_request(
                "POST",
                "/api/flow/project-1/preview",
                "localhost:4111",
                &origins,
                &["same-origin"],
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        let response = catalog_request(
            "POST",
            "/api/flow/project-1/preview",
            "localhost:4111",
            &["http://localhost:4111"],
            &[],
        )
        .await?;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 64)
                .await?
                .as_ref(),
            b"native flow reached"
        );
        Ok(())
    }

    #[tokio::test]
    async fn native_flow_preview_registration_is_exact_and_post_only()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, path, allow) in [
            ("GET", "/api/flow/project-1/preview", "POST"),
            ("HEAD", "/api/flow/project-1/preview", "POST"),
            ("PUT", "/api/flow/project-1/preview", "POST"),
            ("PATCH", "/api/flow/project-1/preview", "POST"),
            ("DELETE", "/api/flow/project-1/preview", "POST"),
            ("POST", "/api/flow/project-1/preview/extra", ""),
        ] {
            let response = catalog_request(
                method,
                path,
                "localhost:4111",
                &["http://localhost:4111"],
                &[],
            )
            .await?;
            let expected = if allow.is_empty() {
                axum::http::StatusCode::NOT_FOUND
            } else {
                axum::http::StatusCode::METHOD_NOT_ALLOWED
            };
            assert_eq!(response.status(), expected, "{method} {path}");
            if !allow.is_empty() {
                assert_eq!(response.headers()[header::ALLOW], allow, "{method} {path}");
            }
        }
        for method in ["GET", "HEAD"] {
            let response = catalog_request(
                method,
                "/api/flow/project-1/preview",
                "localhost:4111",
                &[],
                &["same-origin"],
            )
            .await?;
            assert_eq!(response.status(), axum::http::StatusCode::BAD_REQUEST);
        }
        Ok(())
    }

    #[test]
    fn registry_rows_keep_their_declared_body_limit_outside_observability() {
        assert_eq!(
            body_limit(
                &Method::PUT,
                "/api/v1/runs/run/artifacts/content/sha256:abc"
            ),
            Some(10_485_760)
        );
        assert_eq!(
            body_limit(&Method::POST, "/api/v1/workflow-versions"),
            Some(2_097_152)
        );
        assert_eq!(
            body_limit(&Method::POST, "/api/v1/responses"),
            Some(DEFAULT_BODY_LIMIT)
        );
        assert_eq!(
            body_limit(&Method::POST, "/api/observability/traces/delete"),
            Some(OBSERVABILITY_BODY_LIMIT)
        );
        assert_eq!(
            body_limit(&Method::POST, "/api/v1/not-a-registered-row"),
            Some(DEFAULT_BODY_LIMIT)
        );
    }

    #[tokio::test]
    async fn head_response_does_not_add_or_retain_content_length() {
        let mut response = Response::new(Body::from("vector response"));
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from_static("15"));
        let response = head_response(response);
        assert_eq!(response.body().size_hint().exact(), None);
        assert!(!response.headers().contains_key(header::CONTENT_LENGTH));
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 64)
                .await
                .unwrap()
                .len(),
            0
        );
    }
}
