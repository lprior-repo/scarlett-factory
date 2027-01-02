use std::time::Duration;

use axum::{
    body::{Body, HttpBody, to_bytes},
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;

pub(super) const DEFAULT_BODY_LIMIT: usize = 4_718_592;
const OBSERVABILITY_BODY_LIMIT: usize = 262_144;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const EXPOSE_HEADERS: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");
const ALLOW_METHODS: HeaderValue = HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE,OPTIONS");
const ALLOW_HEADERS: HeaderValue = HeaderValue::from_static(
    "Content-Type,Authorization,x-scarlett-client-type,x-scarlett-dev-playground,x-scarlett-thread,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
);

pub(super) async fn handle(mut request: Request, next: Next) -> Response {
    if !is_api_path(request.uri().path()) {
        return next.run(request).await;
    }
    let native_flow_read = super::factory_request_gate::native_flow_read(&request);
    let workflow_catalog_read = browser_workflow_catalog_read(&request);
    let is_head = request.method() == Method::HEAD;
    if is_head {
        *request.method_mut() = Method::GET;
    }
    let is_options = request.method() == Method::OPTIONS;
    let headers = request.headers().clone();
    let mut response = if !is_options
        && !is_public_route(request.method(), request.uri().path())
        && !super::factory_request_gate::local_request(&request)
        && !native_flow_read
        && !workflow_catalog_read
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
        response = head_response(response);
    }
    apply_cors(&headers, response, is_options)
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
        && super::factory_request_gate::local_host(request)
}

fn head_response(response: Response) -> Response {
    let (mut parts, body) = response.into_parts();
    if body.size_hint().exact().is_none() {
        parts
            .headers
            .insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, super::factory_router::head_body())
}

async fn dispatch(request: Request, next: Next) -> Response {
    if request.method() == Method::OPTIONS {
        return StatusCode::NO_CONTENT.into_response();
    }
    let path = super::factory_scarlett_api_stored_agents::hono_routed_path(request.uri().path());
    if !registered_method(request.method(), &path) {
        let allowed = super::factory_route_registry::allowed_methods(&path);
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
            )
        }
        _ => false,
    }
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
    if let Some(operation) = super::parity::find(method, path) {
        return Some(operation.body_limit);
    }
    let limited_observability_route = matches!(
        path,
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
        Router,
        body::{Body, HttpBody},
        extract::Request,
        http::{HeaderValue, StatusCode, header},
        middleware,
        response::Response,
        routing::any,
    };
    use tower::ServiceExt;

    use super::{DEFAULT_BODY_LIMIT, head_response};

    async fn gate_request(
        method: &str,
        path: &str,
        origin: Option<&str>,
        body: Body,
    ) -> Result<Response, Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost:4111");
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let response = Router::new()
            .fallback(any(|| async { (StatusCode::OK, "route reached") }))
            .layer(middleware::from_fn(super::handle))
            .oneshot(request.body(body)?)
            .await?;
        Ok(response)
    }

    #[tokio::test]
    async fn registered_paths_reject_wrong_methods_before_routing()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, path, allow) in [
            ("GET", "/api/v1/system/prune/runs", "POST"),
            ("POST", "/api/v1/system/info", "GET,HEAD"),
            ("DELETE", "/api/v1/settings", "GET,HEAD"),
            ("DELETE", "/api/v1/runs", "GET,HEAD,POST"),
            ("POST", "/api/agents", "GET,HEAD"),
        ] {
            let response =
                gate_request(method, path, Some("http://localhost:4111"), Body::empty()).await?;
            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {path}"
            );
            assert_eq!(response.headers()[header::ALLOW], allow, "{method} {path}");
            assert!(
                axum::body::to_bytes(response.into_body(), 64)
                    .await?
                    .is_empty()
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn method_rejection_preserves_auth_not_found_and_body_limits()
    -> Result<(), Box<dyn std::error::Error>> {
        let response =
            gate_request("GET", "/api/v1/system/prune/runs", None, Body::empty()).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = gate_request(
            "GET",
            "/api/v1/system/absent",
            Some("http://localhost:4111"),
            Body::empty(),
        )
        .await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 64)
                .await?
                .as_ref(),
            b"404 Not Found"
        );

        let response = gate_request(
            "POST",
            "/api/v1/system/prune/runs",
            Some("http://localhost:4111"),
            Body::from(vec![0; DEFAULT_BODY_LIMIT + 1]),
        )
        .await?;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 128)
                .await?
                .as_ref(),
            br#"{"error":"Request body too large"}"#
        );
        Ok(())
    }

    async fn catalog_request(
        method: &str,
        path: &str,
        host: &str,
        origins: &[&str],
        sites: &[&str],
    ) -> Result<Response, Box<dyn std::error::Error>> {
        use axum::extract::Request;

        let mut request = Request::builder()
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
            .oneshot(request.body(Body::empty())?)
            .await?;
        Ok(response)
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
                axum::http::StatusCode::UNAUTHORIZED,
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
            assert_eq!(
                response.status(),
                axum::http::StatusCode::UNAUTHORIZED,
                "{method}"
            );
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
            assert_eq!(
                response.status(),
                axum::http::StatusCode::UNAUTHORIZED,
                "{method} {path}"
            );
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
        for (method, path) in [
            ("GET", "/api/flow/project-1/preview"),
            ("HEAD", "/api/flow/project-1/preview"),
            ("PUT", "/api/flow/project-1/preview"),
            ("PATCH", "/api/flow/project-1/preview"),
            ("DELETE", "/api/flow/project-1/preview"),
            ("POST", "/api/flow/project-1/preview/extra"),
        ] {
            let response = catalog_request(
                method,
                path,
                "localhost:4111",
                &["http://localhost:4111"],
                &[],
            )
            .await?;
            assert_eq!(
                response.status(),
                axum::http::StatusCode::NOT_FOUND,
                "{method} {path}"
            );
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
            assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        }
        Ok(())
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
