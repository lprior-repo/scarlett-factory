use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::any,
};
use serde_json::json;

use super::{factory_request_gate, native_json};

#[cfg_attr(not(test), allow(dead_code))]
pub mod mastra;

pub mod error;
pub mod page;
pub mod principal;
pub mod project;
pub mod request_id;
pub mod scope_audit;
#[cfg(test)]
#[path = "tests.rs"]
mod foundation_tests;

pub use error::{ApiError, ErrorIssue, HttpError};
pub use page::{Page, PageCursor, PageRequest};
pub use principal::{ApiPrincipal, CredentialStore, NewCredential, PrincipalKind};
pub use project::ProjectScope;
pub use request_id::RequestId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    Fabro,
    Mastra,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Legacy,
    ExplicitDispatch,
    Typed501,
    ExistingSurface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Operation {
    pub family: Family,
    pub operation: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub slice: &'static str,
    pub state: State,
    pub public: bool,
    pub body_limit: usize,
}

mod operations;
pub(crate) use operations::OPERATIONS;

pub(crate) fn find(method: &Method, path: &str) -> Option<&'static Operation> {
    let method = if method == Method::HEAD {
        &Method::GET
    } else {
        method
    };
    let decoded;
    let path = if path.contains('%') {
        decoded = path
            .split('/')
            .map(|segment| {
                crate::factory_spa::percent_decode(segment)
                    .unwrap_or(std::borrow::Cow::Borrowed(segment))
            })
            .collect::<Vec<_>>()
            .join("/");
        &decoded
    } else {
        path
    };
    matching(method, path, OPERATIONS)
}

fn matching<'a>(method: &Method, path: &str, operations: &'a [Operation]) -> Option<&'a Operation> {
    operations
        .iter()
        .filter(|operation| {
            (operation.method == "ALL" || operation.method == method.as_str())
                && path_matches(operation.path, path)
        })
        .min_by_key(|operation| {
            (
                operation
                    .path
                    .split('/')
                    .filter(|segment| parameter(segment))
                    .count(),
                operation.path.len(),
            )
        })
}

pub(crate) fn path_matches(template: &str, path: &str) -> bool {
    let mut expected = template.split('/').peekable();
    let mut actual = path.split('/').peekable();
    loop {
        match (expected.next(), actual.next()) {
            (None, None) => return true,
            (Some("*"), _) => return true,
            (Some(segment), Some(value)) if parameter(segment) && !value.is_empty() => {}
            (Some(segment), Some(value)) if segment == value => {}
            (Some(segment), None)
                if segment.starts_with('{') && segment.ends_with("?}")
                    || segment.starts_with(':') && segment.ends_with('?') => {}
            _ => return false,
        }
        if expected.peek().is_none() && actual.peek().is_none() {
            return true;
        }
    }
}

fn parameter(segment: &str) -> bool {
    segment.starts_with(':')
        || segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sample_path(path: &str) -> String {
    path.split('/')
        .map(|segment| if parameter(segment) { "value" } else { segment })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn router_for(operations: &[Operation]) -> Router {
    let operations = operations.to_vec();
    Router::new().fallback(any(move |request: Request| {
        let operations = operations.clone();
        async move {
            let path = request.uri().path();
            let operation = matching(request.method(), path, &operations);
            match operation {
                Some(operation) => typed_not_implemented(operation, request.headers()),
                None => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }))
}

pub(crate) fn typed_not_implemented(operation: &Operation, headers: &HeaderMap) -> Response {
    let body = match operation.family {
        Family::Mastra => json!({
            "error": "Not implemented",
            "operation": operation.operation,
            "slice": operation.slice
        }),
        Family::Fabro => json!({
            "errors": [{
                "status": StatusCode::NOT_IMPLEMENTED.as_u16(),
                "title": "Not Implemented",
                "detail": format!("{} is not implemented", operation.operation),
                "code": "not_implemented",
                "meta": {"operation": operation.operation, "slice": operation.slice}
            }]
        }),
    };
    native_json(StatusCode::NOT_IMPLEMENTED, body, headers)
}

pub(crate) fn method_not_allowed(path: &str) -> Option<Response> {
    let allowed = OPERATIONS
        .iter()
        .filter(|operation| {
            operation.family == Family::Fabro
                && operation.state == State::ExistingSurface
                && path_matches(operation.path, path)
        })
        .map(|operation| match operation.method {
            "GET" => "GET,HEAD",
            method => method,
        })
        .collect::<Vec<_>>();
    (!allowed.is_empty()).then(|| {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, allowed.join(","))],
        )
            .into_response()
    })
}

pub(crate) async fn dispatch(request: Request, next: Next) -> Response {
    let path = super::factory_scarlett_api_stored_agents::hono_routed_path(request.uri().path());
    let Some(operation) = find(request.method(), &path) else {
        return next.run(request).await;
    };
    match operation.state {
        State::Typed501 => typed_not_implemented(operation, request.headers()),
        State::ExplicitDispatch => dispatch_v1(request, &path).await,
        State::Legacy | State::ExistingSurface => next.run(request).await,
    }
}

async fn dispatch_v1(request: Request, path: &str) -> Response {
    if !super::local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    if path == "/api/v1/responses" || path.starts_with("/api/v1/responses/") {
        return super::factory_scarlett_api_responses::dispatch(request, path).await;
    }
    if path == "/api/v1/conversations" || path.starts_with("/api/v1/conversations/") {
        return super::factory_scarlett_api_conversations::dispatch(request, path).await;
    }
    next_not_found(request.headers())
}

fn next_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Not found"}),
        headers,
    )
}

pub(crate) async fn outside_api_dispatch(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let Some(operation) = find(request.method(), path).filter(|operation| {
        operation.family == Family::Fabro
            && operation.state == State::Typed501
            && !path.starts_with("/api/")
    }) else {
        return next.run(request).await;
    };
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    typed_not_implemented(operation, request.headers())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use axum::{
        Router,
        body::Body,
        http::{Method, Request, StatusCode},
        response::{IntoResponse, Response},
    };
    use tower::ServiceExt;

    use super::{
        Family, OPERATIONS, State, dispatch, find, method_not_allowed, outside_api_dispatch,
        router_for, sample_path,
    };

    #[test]
    fn registry_has_every_operation_once_and_expected_cutover_states() {
        assert_eq!(OPERATIONS.len(), 630);
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.family == Family::Fabro)
                .count(),
            165
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.family == Family::Mastra)
                .count(),
            465
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::Legacy)
                .count(),
            378
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::ExplicitDispatch)
                .count(),
            7
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| matches!(
                    operation.state,
                    State::Legacy | State::ExplicitDispatch
                ))
                .count(),
            385
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::Typed501
                    && operation.family == Family::Mastra)
                .count(),
            80
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::Typed501
                    && operation.family == Family::Fabro)
                .count(),
            156
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::ExistingSurface)
                .count(),
            9
        );
        let keys = OPERATIONS
            .iter()
            .map(|operation| (operation.method, operation.path))
            .collect::<HashSet<_>>();
        assert_eq!(keys.len(), OPERATIONS.len());
    }

    #[tokio::test]
    async fn all_rows_reach_their_isolated_slice_router() -> Result<(), Box<dyn std::error::Error>>
    {
        let app = router_for(OPERATIONS);
        for operation in OPERATIONS {
            let request = Request::builder()
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                axum::http::StatusCode::NOT_IMPLEMENTED,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }

    async fn unreachable_fallback() -> Response {
        StatusCode::IM_A_TEAPOT.into_response()
    }

    fn fallback_router() -> Router {
        Router::new().fallback(axum::routing::any(unreachable_fallback))
    }

    fn local_request(method: Method, path: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4111")
            .header("origin", "http://127.0.0.1:4111")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn production_dispatch_preserves_legacy_and_intercepts_only_typed_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        let legacy = app
            .clone()
            .oneshot(local_request(Method::GET, "/api/agents"))
            .await?;
        assert_eq!(legacy.status(), StatusCode::IM_A_TEAPOT);
        let existing = app
            .clone()
            .oneshot(local_request(Method::GET, "/health"))
            .await?;
        assert_eq!(existing.status(), StatusCode::IM_A_TEAPOT);
        let mastra = app
            .clone()
            .oneshot(local_request(Method::GET, "/api/agents/list/light"))
            .await?;
        assert_eq!(mastra.status(), StatusCode::NOT_IMPLEMENTED);
        let body = axum::body::to_bytes(mastra.into_body(), 4096).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(body["error"], "Not implemented");
        assert_eq!(body["operation"], "LIST_AGENTS_LIGHT_ROUTE");
        assert_eq!(body["slice"], "MA01");
        let fabro = app
            .oneshot(local_request(Method::GET, "/api/v1/runs"))
            .await?;
        assert_eq!(fabro.status(), StatusCode::NOT_IMPLEMENTED);
        let body = axum::body::to_bytes(fabro.into_body(), 4096).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(body["errors"][0]["status"], 501);
        assert_eq!(body["errors"][0]["code"], "not_implemented");
        assert_eq!(body["errors"][0]["meta"]["slice"], "FB04");
        Ok(())
    }

    #[tokio::test]
    async fn explicit_v1_rows_keep_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        let remote = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/responses")
            .header("host", "example.com")
            .header("origin", "https://example.com")
            .body(Body::from("{}"))?;
        let response = app.clone().oneshot(remote).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let local = Request::builder()
            .method(Method::POST)
            .uri("/api/v1/responses")
            .header("host", "127.0.0.1:4111")
            .header("origin", "http://127.0.0.1:4111")
            .body(Body::from("{}"))?;
        let response = app.oneshot(local).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 4096).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert!(body.get("error").is_some());
        Ok(())
    }

    #[tokio::test]
    async fn outside_api_dispatch_keeps_loopback_guard() -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(outside_api_dispatch));
        let remote = Request::builder()
            .method(Method::POST)
            .uri("/auth/login/dev-token")
            .header("host", "example.com")
            .header("origin", "https://example.com")
            .body(Body::empty())?;
        assert_eq!(
            app.clone().oneshot(remote).await?.status(),
            StatusCode::UNAUTHORIZED
        );
        let local = app
            .clone()
            .oneshot(local_request(Method::POST, "/auth/login/dev-token"))
            .await?;
        assert_eq!(local.status(), StatusCode::NOT_IMPLEMENTED);
        let unrelated = app.oneshot(local_request(Method::GET, "/")).await?;
        assert_eq!(unrelated.status(), StatusCode::IM_A_TEAPOT);
        Ok(())
    }

    #[test]
    fn only_served_fabro_paths_answer_a_wrong_method_with_405() {
        let response = method_not_allowed("/api/v1/system/prune/runs").unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()["allow"], "POST");
        let response = method_not_allowed("/api/v1/settings").unwrap();
        assert_eq!(response.headers()["allow"], "GET,HEAD");
        assert!(method_not_allowed("/api/v1/runs").is_none());
        assert!(method_not_allowed("/api/agents").is_none());
        assert!(method_not_allowed("/api/v1/system/absent").is_none());
    }

    #[test]
    fn lookup_distinguishes_parameters_and_methods() {
        assert_eq!(
            find(&axum::http::Method::GET, "/api/v1/responses/response")
                .map(|operation| operation.operation),
            Some("GET_RESPONSE_ROUTE")
        );
        assert!(find(&axum::http::Method::PATCH, "/api/v1/responses/response").is_none());
        assert_eq!(
            find(&axum::http::Method::GET, "/api/v1/runs/run/graph")
                .map(|operation| operation.slice),
            Some("FB03")
        );
    }
}
