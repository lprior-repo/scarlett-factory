#[path = "native_flow/answer.rs"]
mod answer;
#[path = "native_flow/cancel.rs"]
mod cancel;
#[path = "native_flow/common.rs"]
mod common;
#[path = "native_flow/list.rs"]
mod list;
#[path = "native_flow/preview.rs"]
mod preview;
#[path = "native_flow/pause.rs"]
mod pause;
pub(super) use pause::{pause, resume};
#[path = "native_flow/replay.rs"]
mod replay;
pub(super) use replay::{compare, replay};
#[path = "native_flow/start.rs"]
mod start;

pub(super) use answer::answer;
pub(super) use cancel::cancel;
pub(super) use list::list;
pub(super) use preview::preview;
pub(super) use start::start;

use std::time::Duration;

use axum::{
    Extension,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use scarlett_runtime::flow::owner;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::{ProjectReads, native_json, request_auth};

const MAX_SOURCE_BYTES: i32 = 1_048_576;
const READ_TIMEOUT: Duration = Duration::from_secs(10);

struct Scope {
    org: String,
    project: String,
    run: Uuid,
    execution: Option<i32>,
}

fn failure(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn require_project_scope(request: &Request, project: &str) -> Result<(), Response> {
    let Some(scope) = request
        .extensions()
        .get::<crate::units::contract::ProjectScope>()
    else {
        return Ok(());
    };
    let matches = Uuid::parse_str(project).is_ok_and(|id| id == scope.project_id());
    if matches {
        Ok(())
    } else {
        Err(failure(
            StatusCode::NOT_FOUND,
            "Flow run not found",
            request.headers(),
        ))
    }
}

fn scope(request: &Request, project: String, run: &str) -> Result<Scope, Response> {
    require_project_scope(request, &project)?;
    let headers = request.headers();
    let auth = request_auth::resolve_native_flow_read_auth(request)
        .map_err(|_| failure(StatusCode::UNAUTHORIZED, "unauthorized", headers))?;
    if project.is_empty() || project.len() > 128 || project.contains('\0') {
        return Err(failure(StatusCode::BAD_REQUEST, "Invalid project", headers));
    }
    let run = Uuid::parse_str(run)
        .map_err(|_| failure(StatusCode::BAD_REQUEST, "Invalid run UUID", headers))?;
    let execution = execution_query(request.uri().query())
        .map_err(|()| failure(StatusCode::BAD_REQUEST, "Invalid execution query", headers))?;
    Ok(Scope {
        org: auth.org_id,
        project,
        run,
        execution,
    })
}

fn execution_query(query: Option<&str>) -> Result<Option<i32>, ()> {
    let query = match query {
        None | Some("") => return Ok(None),
        Some(query) => query,
    };
    let query = match query.strip_suffix('&') {
        Some(query) => query,
        None => query,
    };
    let value = query.strip_prefix("execution=").ok_or(())?;
    if value.is_empty()
        || value.len() > 10
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(());
    }
    value.parse::<i32>().map(Some).map_err(|_| ())
}

async fn authorize(pool: &PgPool, scope: &Scope) -> Result<(), sqlx::Error> {
    authorize_project(pool, &scope.org, &scope.project).await
}

async fn authorize_project(pool: &PgPool, org: &str, project: &str) -> Result<(), sqlx::Error> {
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id::text = $2)",
    )
    .bind(org)
    .bind(project)
    .fetch_one(pool)
    .await?;
    if allowed {
        Ok(())
    } else {
        Err(sqlx::Error::RowNotFound)
    }
}

fn read_error(error: sqlx::Error, headers: &HeaderMap) -> Response {
    match error {
        sqlx::Error::RowNotFound => failure(StatusCode::NOT_FOUND, "Flow run not found", headers),
        _ => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read flow run",
            headers,
        ),
    }
}

async fn report(pool: &PgPool, scope: &Scope) -> Result<Value, sqlx::Error> {
    authorize(pool, scope).await?;
    owner::inspect_execution(pool, &scope.project, scope.run, scope.execution).await
}

pub(super) async fn inspect(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match scope(&request, project, &run) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let headers = request.headers();
    let response = match tokio::time::timeout(READ_TIMEOUT, report(&storage.pool, &scope)).await {
        Ok(Ok(report)) => native_json(StatusCode::OK, report, headers),
        Ok(Err(error)) => read_error(error, headers),
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Flow read timed out",
            headers,
        ),
    };
    private(response)
}

async fn diagram_html(pool: &PgPool, scope: &Scope) -> Result<String, sqlx::Error> {
    let report = report(pool, scope).await?;
    let digest = report
        .get("digest")
        .and_then(Value::as_str)
        .ok_or_else(|| sqlx::Error::Protocol("Missing flow graph digest".into()))?;
    let source: Option<String> = sqlx::query_scalar(
        "SELECT CASE WHEN octet_length(g.source) <= $3 THEN g.source END
         FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest
         WHERE r.project_id = $1 AND r.run_id = $2 AND encode(g.digest, 'hex') = $4",
    )
    .bind(&scope.project)
    .bind(scope.run)
    .bind(MAX_SOURCE_BYTES)
    .bind(digest)
    .fetch_one(pool)
    .await?;
    let source =
        source.ok_or_else(|| sqlx::Error::Protocol("Flow source exceeds read limit".into()))?;
    owner::visualize(&source, &report)
}

pub(super) async fn diagram(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match scope(&request, project, &run) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let headers = request.headers();
    let response =
        match tokio::time::timeout(READ_TIMEOUT, diagram_html(&storage.pool, &scope)).await {
            Ok(Ok(html)) => Html(html).into_response(),
            Ok(Err(error)) => read_error(error, headers),
            Err(_) => failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Flow read timed out",
                headers,
            ),
        };
    private(response)
}

fn private(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static(
        "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'self'",
    ));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    fn request(origin: Option<&str>, query: &str) -> Result<Request, axum::http::Error> {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .uri(format!(
                "/api/flow/project/runs/00000000-0000-0000-0000-000000000001{query}"
            ))
            .header("host", "localhost:4111");
        if let Some(origin) = origin {
            request = request.header("origin", origin);
        }
        request
            .extension(crate::connection_metadata::ConnectionMetadata::new(
                ([127, 0, 0, 1], 12345).into(),
                ([127, 0, 0, 1], 4111).into(),
            ))
            .body(Body::empty())
    }

    #[test]
    fn scope_requires_local_identity_before_validating_run() -> Result<(), axum::http::Error> {
        for origin in [None, Some("https://example.com")] {
            let response = scope(&request(origin, "")?, "project".into(), "invalid");
            assert!(
                matches!(response, Err(response) if response.status() == StatusCode::UNAUTHORIZED)
            );
        }
        Ok(())
    }

    #[test]
    fn scope_rejects_invalid_run_and_unknown_query() -> Result<(), axum::http::Error> {
        for (run, query) in [
            ("invalid", ""),
            ("00000000-0000-0000-0000-000000000001", "?unknown=1"),
        ] {
            let response = scope(
                &request(Some("http://localhost:4111"), query)?,
                "project".into(),
                run,
            );
            assert!(
                matches!(response, Err(response) if response.status() == StatusCode::BAD_REQUEST)
            );
        }
        Ok(())
    }

    #[test]
    fn execution_query_accepts_canonical_numbers_and_one_trailing_separator() {
        for query in [None, Some("")] {
            assert_eq!(execution_query(query), Ok(None));
        }
        for (query, execution) in [
            ("execution=0", 0),
            ("execution=1", 1),
            ("execution=2147483647", i32::MAX),
            ("execution=0&", 0),
            ("execution=12&", 12),
        ] {
            assert_eq!(execution_query(Some(query)), Ok(Some(execution)));
        }
    }

    #[test]
    fn execution_query_rejects_noncanonical_or_extra_fields() {
        for query in [
            "execution=",
            "execution=-1",
            "execution=+1",
            "execution=01",
            "execution=00",
            "execution=2147483648",
            "execution=99999999999",
            "execution=1.0",
            "execution=%31",
            "execution= 1",
            "execution=1 ",
            "execution=１",
            "execution=1&execution=1",
            "execution=1&other=2",
            "other=2&execution=1",
            "execution=1&&",
            "&execution=1",
            "&",
            "other=1",
            "execution",
            "execution=1=2",
        ] {
            assert_eq!(execution_query(Some(query)), Err(()), "{query}");
        }
    }

    #[test]
    fn scope_preserves_execution_selection() -> Result<(), axum::http::Error> {
        for query in ["?execution=12", "?execution=12&"] {
            let selected = scope(
                &request(Some("http://localhost:4111"), query)?,
                "project".into(),
                "00000000-0000-0000-0000-000000000001",
            );
            assert!(matches!(selected, Ok(scope) if scope.execution == Some(12)));
        }
        Ok(())
    }

    #[test]
    fn scope_rejects_a_project_outside_the_authenticated_scope() -> Result<(), axum::http::Error> {
        let mut request = request(Some("http://localhost:4111"), "")?;
        request
            .extensions_mut()
            .insert(crate::units::contract::ProjectScope::new(
                "local",
                Uuid::from_u128(2),
            ));
        let response = scope(
            &request,
            "00000000-0000-0000-0000-000000000001".into(),
            "00000000-0000-0000-0000-000000000001",
        );
        assert!(matches!(response, Err(response) if response.status() == StatusCode::NOT_FOUND));
        request
            .extensions_mut()
            .insert(crate::units::contract::ProjectScope::new(
                "local",
                Uuid::from_u128(1),
            ));
        assert!(
            scope(
                &request,
                "00000000-0000-0000-0000-000000000001".into(),
                "00000000-0000-0000-0000-000000000001",
            )
            .is_ok()
        );
        Ok(())
    }

    #[test]
    fn scope_uses_authenticated_org() -> Result<(), axum::http::Error> {
        let scope = scope(
            &request(Some("http://localhost:4111"), "")?,
            "project".into(),
            "00000000-0000-0000-0000-000000000001",
        );
        assert!(matches!(scope, Ok(scope) if scope.org == "local" && scope.project == "project"));
        Ok(())
    }

    #[tokio::test]
    async fn browser_get_is_scoped_and_does_not_change_other_auth()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut request = request(None, "")?;
        request.headers_mut().insert(
            "sec-fetch-site",
            header::HeaderValue::from_static("same-origin"),
        );
        assert!(request_auth::resolve_native_flow_read_auth(&request).is_ok());
        assert!(request_auth::resolve_request_auth(&request).is_err());
        assert_eq!(api_gated(request).await?.status(), StatusCode::NO_CONTENT);
        Ok(())
    }

    async fn api_gated(mut request: Request) -> Result<Response, std::convert::Infallible> {
        use axum::{Router, middleware, routing::any};
        use tower::ServiceExt;
        if request_auth::resolve_native_flow_read_auth(&request).is_ok() {
            request.extensions_mut().insert(
                crate::units::contract::principal::ApiPrincipal::local(Vec::new(), None),
            );
            request
                .extensions_mut()
                .insert(crate::units::contract::project::ProjectScope::new(
                    "local",
                    uuid::Uuid::nil(),
                ));
        }
        Router::new()
            .route(
                "/api/flow/{project}/runs/{run}",
                any(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/api/flow/{project}/runs/{run}/diagram",
                any(|| async { StatusCode::NO_CONTENT }),
            )
            .layer(middleware::from_fn(super::super::super::gate::handle))
            .layer(axum::Extension(
                sqlx::PgPool::connect_lazy("postgres://unused").expect("lazy pool"),
            ))
            .layer(middleware::map_request(crate::units::loopback_peer))
            .oneshot(request)
            .await
    }

    #[tokio::test]
    async fn api_middleware_limits_browser_exception_to_native_get()
    -> Result<(), Box<dyn std::error::Error>> {
        for (method, path, origin, site, expected) in [
            (
                "GET",
                "/api/flow/project/runs/run/diagram",
                None,
                "same-origin",
                StatusCode::NO_CONTENT,
            ),
            (
                "HEAD",
                "/api/flow/project/runs/run",
                None,
                "same-origin",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "POST",
                "/api/flow/project/runs/run",
                None,
                "same-origin",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "GET",
                "/api/flow/project/runs/run",
                Some("https://example.com"),
                "same-origin",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "GET",
                "/api/flow/project/runs/run",
                None,
                "cross-site",
                StatusCode::UNAUTHORIZED,
            ),
        ] {
            let mut request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri(path)
                .header("host", "localhost:4111")
                .header("sec-fetch-site", site);
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            assert_eq!(
                api_gated(request.body(Body::empty())?).await?.status(),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn browser_gate_rejects_conflicting_and_duplicate_headers() -> Result<(), axum::http::Error> {
        for (key, values) in [
            ("origin", vec!["https://example.com"]),
            (
                "origin",
                vec!["http://localhost:4111", "http://localhost:4111"],
            ),
            ("sec-fetch-site", vec!["cross-site"]),
            ("sec-fetch-site", vec!["same-origin"]),
        ] {
            let mut request = request(None, "")?;
            request.headers_mut().insert(
                "sec-fetch-site",
                header::HeaderValue::from_static("same-origin"),
            );
            for value in values {
                request
                    .headers_mut()
                    .append(key, header::HeaderValue::from_static(value));
            }
            assert!(request_auth::resolve_native_flow_read_auth(&request).is_err());
        }
        Ok(())
    }

    #[test]
    fn browser_gate_rejects_remote_host_and_cross_site_even_with_local_origin()
    -> Result<(), axum::http::Error> {
        let mut remote = request(None, "")?;
        remote.headers_mut().insert(
            header::HOST,
            header::HeaderValue::from_static("example.com"),
        );
        remote.headers_mut().insert(
            "sec-fetch-site",
            header::HeaderValue::from_static("same-origin"),
        );
        assert!(request_auth::resolve_native_flow_read_auth(&remote).is_err());
        let mut cross_site = request(Some("http://localhost:4111"), "")?;
        cross_site.headers_mut().insert(
            "sec-fetch-site",
            header::HeaderValue::from_static("cross-site"),
        );
        assert!(request_auth::resolve_native_flow_read_auth(&cross_site).is_err());
        Ok(())
    }

    #[test]
    fn browser_gate_is_exactly_scoped_to_native_get_routes() -> Result<(), axum::http::Error> {
        for path in [
            "/api/workflows",
            "/api/flow/project/runs/run/",
            "/api/flow/project/runs/run/other",
            "/api/flow/project/runs/run/diagram/other",
            "/api/flow/project%2Fother/runs/run",
        ] {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .uri(path)
                .header("host", "localhost:4111")
                .header("sec-fetch-site", "same-origin")
                .body(Body::empty())?;
            assert!(request_auth::resolve_native_flow_read_auth(&request).is_err());
        }
        for method in ["POST", "PUT", "DELETE", "HEAD"] {
            let mut request = request(None, "")?;
            *request.method_mut() = axum::http::Method::from_bytes(method.as_bytes())
                .map_err(axum::http::Error::from)?;
            request.headers_mut().insert(
                "sec-fetch-site",
                header::HeaderValue::from_static("same-origin"),
            );
            assert!(request_auth::resolve_native_flow_read_auth(&request).is_err());
        }
        Ok(())
    }

    #[test]
    fn registry_exposes_only_native_get_reads() {
        use super::super::super::route_registry_api::is_registered;
        use axum::http::Method;
        for path in [
            "/api/flow/project/runs/run",
            "/api/flow/project/runs/run/diagram",
        ] {
            assert!(is_registered(&Method::GET, path));
            for method in [Method::POST, Method::PUT, Method::DELETE] {
                assert!(!is_registered(&method, path));
            }
        }
        assert!(!is_registered(
            &Method::GET,
            "/api/flow/project/runs/run/other"
        ));
    }

    #[test]
    fn private_responses_disable_caching_and_active_content() {
        let response = private(Html("<main>Flow</main>").into_response());
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            response.headers()[header::X_CONTENT_TYPE_OPTIONS],
            "nosniff"
        );
        assert!(
            response
                .headers()
                .contains_key(header::CONTENT_SECURITY_POLICY)
        );
    }
}
