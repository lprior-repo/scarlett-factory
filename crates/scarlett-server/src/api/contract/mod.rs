use std::cmp::Ordering;
use std::sync::LazyLock;

use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::any,
};
use serde_json::json;

use super::{native_json, request_gate};

#[cfg_attr(not(test), allow(dead_code))]
pub mod agent_api;

#[cfg(test)]
mod blocked_routes_tests;
pub mod error;
#[cfg(test)]
#[path = "tests.rs"]
mod foundation_tests;
#[path = "../../contract/stream.rs"]
pub mod stream;
#[cfg(test)]
pub(crate) const ROUTE_PROBE: &str = "x-scarlett-route-probe";
pub mod page;
pub mod principal;
pub mod project;
pub mod request_id;
pub mod scope_audit;

pub use error::{ApiError, ErrorIssue, HttpError, ValidationContext};
pub use page::{Page, PageCursor, PageRequest};
pub use principal::{
    ApiPrincipal, CredentialKind, CredentialStore, IssueCredential, IssuedCredential,
    NewCredential, PrincipalKind,
};
pub use project::ProjectScope;
pub use request_id::RequestId;

pub fn authorize_request<'a>(
    pool: &'a sqlx::PgPool,
    request: &Request,
) -> impl Future<Output = Result<(ApiPrincipal, ProjectScope), ApiError>> + Send + use<'a> {
    let input = principal::ResolveInput::extract(request);
    let now = jiff::Timestamp::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    authorize_with(pool, input, now, method, path, headers)
}

pub fn authorize_websocket_request<'a>(
    pool: &'a sqlx::PgPool,
    request: &Request,
) -> impl Future<Output = Result<(ApiPrincipal, ProjectScope), ApiError>> + Send + use<'a> {
    let input = principal::ResolveInput::extract(request);
    let now = jiff::Timestamp::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    authorize_websocket_with(pool, input, now, method, path, headers)
}

pub fn authorize_with<'a>(
    pool: &'a sqlx::PgPool,
    input: principal::ResolveInput,
    now: jiff::Timestamp,
    method: Method,
    path: String,
    headers: HeaderMap,
) -> impl Future<Output = Result<(ApiPrincipal, ProjectScope), ApiError>> + Send + 'a {
    async move {
        let principal = ApiPrincipal::resolve_input(pool, input, now).await?;
        let scope = ProjectScope::from_headers(pool, &principal, &headers).await?;
        principal.confine_worker_dispatch(&method, &path)?;
        Ok((principal, scope))
    }
}

pub fn authorize_websocket_with<'a>(
    pool: &'a sqlx::PgPool,
    input: principal::ResolveInput,
    now: jiff::Timestamp,
    method: Method,
    path: String,
    headers: HeaderMap,
) -> impl Future<Output = Result<(ApiPrincipal, ProjectScope), ApiError>> + Send + 'a {
    async move {
        let principal = ApiPrincipal::resolve_input(pool, input, now).await?;
        let scope = ProjectScope::from_websocket_headers(pool, &principal, &headers).await?;
        principal.confine_worker_dispatch(&method, &path)?;
        Ok((principal, scope))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    RunApi,
    AgentApi,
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
pub(crate) mod route_index;
pub(crate) use operations::OPERATIONS;
pub(crate) use route_index::DecodedPath;

use route_index::{MatchRules, RouteIndex};

static OPERATION_INDEX: LazyLock<RouteIndex<'static, Operation>> =
    LazyLock::new(|| RouteIndex::new(OPERATIONS, MatchRules::Parity, compare_specificity));

impl route_index::IndexedRoute for Operation {
    fn method(&self) -> &str {
        self.method
    }

    fn path(&self) -> &str {
        self.path
    }
}

pub(crate) fn find(method: &Method, path: &str) -> Option<&'static Operation> {
    find_decoded(method, &DecodedPath::borrowed(path))
}

pub(crate) fn find_decoded(method: &Method, path: &DecodedPath) -> Option<&'static Operation> {
    path.segments()
        .and_then(|segments| OPERATION_INDEX.find(method, segments))
}

#[cfg(test)]
fn matching<'a>(method: &Method, path: &str, operations: &'a [Operation]) -> Option<&'a Operation> {
    operations
        .iter()
        .filter(|operation| {
            (operation.method == "ALL" || operation.method == method.as_str())
                && linear_path_matches(operation.path, path)
        })
        .max_by(|left, right| compare_specificity(left, right))
}

#[cfg(test)]
fn linear_path_matches(template: &str, path: &str) -> bool {
    let Some(decoded) = path
        .split('/')
        .map(crate::spa::percent_decode)
        .collect::<Option<Vec<_>>>()
    else {
        return false;
    };
    linear_segments_match(template, decoded.iter().map(|segment| segment.as_ref()))
}

#[cfg(test)]
fn linear_segments_match<'a>(template: &str, actual: impl Iterator<Item = &'a str>) -> bool {
    let mut actual = actual.peekable();
    let mut expected = template.split('/');
    loop {
        let Some(segment) = expected.next() else {
            return actual.next().is_none();
        };
        if wildcard(segment) {
            return expected.next().is_none()
                && actual.peek().is_some()
                && actual.all(|value| !value.is_empty());
        }
        let Some(value) = actual.next() else {
            return optional(segment) && expected.all(optional);
        };
        if parameter(segment) {
            if value.is_empty() {
                return false;
            }
        } else if segment != value {
            return false;
        }
    }
}

#[cfg(test)]
fn optional(segment: &str) -> bool {
    (segment.starts_with('{') && segment.ends_with("?}"))
        || (segment.starts_with(':') && segment.ends_with('?'))
}

fn compare_specificity(left: &Operation, right: &Operation) -> Ordering {
    let mut left_segments = left.path.split('/');
    let mut right_segments = right.path.split('/');
    loop {
        match (left_segments.next(), right_segments.next()) {
            (Some(left), Some(right)) => {
                let ordering = segment_specificity(left).cmp(&segment_specificity(right));
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => {
                return left
                    .path
                    .len()
                    .cmp(&right.path.len())
                    .then_with(|| left.path.cmp(right.path))
                    .then_with(|| {
                        usize::from(left.state != State::Typed501)
                            .cmp(&usize::from(right.state != State::Typed501))
                    });
            }
        }
    }
}

fn segment_specificity(segment: &str) -> u8 {
    if wildcard(segment) {
        0
    } else if parameter(segment) {
        1
    } else {
        2
    }
}

pub(crate) fn path_matches(template: &str, path: &str) -> bool {
    path_matches_decoded(template, &DecodedPath::borrowed(path))
}

fn path_matches_decoded(template: &str, path: &DecodedPath) -> bool {
    path.segments().is_some_and(|segments| {
        route_index::template_matches(template, segments, MatchRules::Parity)
    })
}

fn wildcard(segment: &str) -> bool {
    segment == "*" || (segment.starts_with("{*") && segment.ends_with('}'))
}

fn parameter(segment: &str) -> bool {
    !wildcard(segment)
        && (segment.starts_with(':')
            || segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn sample_path(path: &str) -> String {
    path.split('/')
        .map(|segment| if parameter(segment) { "value" } else { segment })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
pub(crate) fn typed501_router_for(operations: &[Operation]) -> Router {
    let operations = operations.to_vec();
    Router::new().fallback(any(move |request: Request| {
        let operations = operations.clone();
        async move {
            let operation = find_in(request.method(), request.uri().path(), &operations);
            match operation {
                Some(operation) if operation.state == State::Typed501 => {
                    typed_not_implemented(operation, request.headers())
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }))
}

#[cfg(test)]
pub(crate) fn existing_surface_router_for(operations: &[Operation]) -> Router {
    let operations = operations.to_vec();
    Router::new().fallback(any(move |request: Request| {
        let operations = operations.clone();
        async move {
            let operation = find_in(request.method(), request.uri().path(), &operations);
            match operation {
                Some(operation) if operation.state == State::ExistingSurface => {
                    StatusCode::NOT_FOUND.into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }))
}

#[cfg(test)]
fn find_in<'a>(method: &Method, path: &str, operations: &'a [Operation]) -> Option<&'a Operation> {
    let method = if method == Method::HEAD {
        &Method::GET
    } else {
        method
    };
    matching(method, path, operations)
}

pub(crate) fn typed_not_implemented(operation: &Operation, headers: &HeaderMap) -> Response {
    let dependency = match operation.operation {
        "AGENT_EXECUTION_ROUTE" => Some("scarlett_runtime::api_runs::{PgEventSource, follow}"),
        "LIST_CHANNEL_PLATFORMS_ROUTE"
        | "LIST_CHANNEL_INSTALLATIONS_ROUTE"
        | "CONNECT_CHANNEL_ROUTE"
        | "RECONCILE_CHANNEL_ROUTE"
        | "DISCONNECT_CHANNEL_ROUTE" => Some("scarlett_server::api::channels::ChannelProvider"),
        _ => None,
    };
    let body = match operation.family {
        Family::AgentApi => {
            let mut body = json!({
                "error": "Not implemented",
                "operation": operation.operation,
                "slice": operation.slice
            });
            if let Some(dependency) = dependency
                && let Some(record) = body.as_object_mut()
            {
                record.insert("dependency".to_owned(), json!(dependency));
            }
            body
        }
        Family::RunApi => json!({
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

pub(crate) async fn dispatch(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let raw_path = request
        .extensions()
        .get::<DecodedPath<'static>>()
        .map(|path| path.raw().to_owned())
        .unwrap_or_else(|| super::stored_agents::hono_routed_path(request.uri().path()));
    let decoded = DecodedPath::new(raw_path);
    let Some(operation) = find_decoded(&method, &decoded) else {
        return next.run(request).await;
    };
    match operation.state {
        State::Typed501 => typed_not_implemented(operation, request.headers()),
        State::ExplicitDispatch => {
            let path = decoded.raw().to_owned();
            dispatch_explicit(request, operation, &path).await
        }
        State::Legacy | State::ExistingSurface => next.run(request).await,
    }
}

async fn dispatch_explicit(request: Request, operation: &Operation, path: &str) -> Response {
    if !super::local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    match (operation.slice, operation.operation) {
        ("FB06", _) => super::run_api::run_activity::dispatch(request, path).await,
        ("MA20", "CREATE_RESPONSE_ROUTE" | "GET_RESPONSE_ROUTE" | "DELETE_RESPONSE_ROUTE") => {
            super::responses::dispatch(request, path).await
        }
        (
            "MA20",
            "CREATE_CONVERSATION_ROUTE"
            | "GET_CONVERSATION_ROUTE"
            | "GET_CONVERSATION_ITEMS_ROUTE"
            | "DELETE_CONVERSATION_ROUTE",
        ) => super::conversations::dispatch(request, path).await,
        _ => next_not_found(request.headers()),
    }
}

fn next_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Not found"}),
        headers,
    )
}

pub(crate) async fn outside_api_dispatch(mut request: Request, next: Next) -> Response {
    #[cfg(test)]
    if request.headers().contains_key(ROUTE_PROBE) {
        return match request.extensions().get::<axum::extract::MatchedPath>() {
            Some(matched) => {
                let mut response = StatusCode::NO_CONTENT.into_response();
                if let Ok(value) = matched.as_str().parse() {
                    response.headers_mut().insert("x-matched-path", value);
                }
                response
            }
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }
    let path = request.uri().path();
    let operation =
        find_decoded(request.method(), &DecodedPath::borrowed(path)).filter(|operation| {
            operation.family == Family::RunApi
                && operation.state == State::Typed501
                && !path.starts_with("/api/")
        });
    let Some(operation) = operation else {
        if request.extensions().get::<DecodedPath<'static>>().is_none() {
            let decoded = DecodedPath::new(super::stored_agents::hono_routed_path(path));
            request.extensions_mut().insert(decoded);
        }
        return next.run(request).await;
    };
    if !request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    typed_not_implemented(operation, request.headers())
}

#[cfg(test)]
mod registry_tests {
    use std::collections::HashSet;

    use axum::{
        Router,
        body::Body,
        http::{Method, Request, StatusCode},
        response::{IntoResponse, Response},
    };
    use tower::ServiceExt;

    use super::{
        DecodedPath, Family, MatchRules, OPERATIONS, Operation, RouteIndex, State,
        compare_specificity, dispatch, find, find_decoded, find_in, matching, outside_api_dispatch,
        path_matches, sample_path, typed501_router_for,
    };

    #[test]
    fn registry_has_every_operation_once_and_expected_cutover_states() {
        assert_eq!(OPERATIONS.len(), 630);
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.family == Family::RunApi)
                .count(),
            165
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.family == Family::AgentApi)
                .count(),
            465
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::Legacy)
                .count(),
            436
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::ExplicitDispatch)
                .count(),
            15
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| matches!(
                    operation.state,
                    State::Legacy | State::ExplicitDispatch
                ))
                .count(),
            451
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::Typed501
                    && operation.family == Family::AgentApi)
                .count(),
            21
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::Typed501
                    && operation.family == Family::RunApi)
                .count(),
            19
        );
        assert_eq!(
            OPERATIONS
                .iter()
                .filter(|operation| operation.state == State::ExistingSurface)
                .count(),
            139
        );
        let keys = OPERATIONS
            .iter()
            .map(|operation| (operation.method, operation.path))
            .collect::<HashSet<_>>();
        assert_eq!(keys.len(), OPERATIONS.len());
    }

    #[tokio::test]
    async fn all_typed_rows_reach_their_isolated_slice_router()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = typed501_router_for(OPERATIONS);
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == State::Typed501)
        {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_IMPLEMENTED,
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
            .extension(crate::connection_metadata::loopback())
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
        let knowledge = app
            .clone()
            .oneshot(local_request(Method::GET, "/api/knowledge"))
            .await?;
        assert_eq!(knowledge.status(), StatusCode::IM_A_TEAPOT);
        let agent_api = app
            .clone()
            .oneshot(local_request(
                Method::POST,
                "/api/agents/agent/generate/vnext",
            ))
            .await?;
        assert_eq!(agent_api.status(), StatusCode::NOT_IMPLEMENTED);
        let body = axum::body::to_bytes(agent_api.into_body(), 4096).await?;
        let body: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(body["error"], "Not implemented");
        assert_eq!(body["operation"], "GENERATE_AGENT_VNEXT_ROUTE");
        assert_eq!(body["slice"], "MA02");
        let run_api = app
            .oneshot(local_request(Method::GET, "/api/v1/runs"))
            .await?;
        assert_eq!(run_api.status(), StatusCode::IM_A_TEAPOT);
        Ok(())
    }

    #[tokio::test]
    async fn fb15_routes_reach_their_existing_handlers() -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        let operations = OPERATIONS
            .iter()
            .filter(|operation| operation.slice == "FB15")
            .collect::<Vec<_>>();
        assert_eq!(operations.len(), 9);
        for operation in operations {
            assert_eq!(
                operation.state,
                State::ExistingSurface,
                "{} {}",
                operation.method,
                operation.path
            );
            let response = app
                .clone()
                .oneshot(local_request(
                    axum::http::Method::from_bytes(operation.method.as_bytes()).unwrap(),
                    &sample_path(operation.path),
                ))
                .await?;
            assert_eq!(
                response.status(),
                StatusCode::IM_A_TEAPOT,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn fb06_rows_enter_native_dispatch_instead_of_returning_typed_501()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        let operations = OPERATIONS
            .iter()
            .filter(|operation| operation.slice == "FB06")
            .collect::<Vec<_>>();
        assert_eq!(operations.len(), 8);
        for operation in operations {
            assert_eq!(operation.state, State::ExplicitDispatch);
            let mut request = local_request(Method::GET, &sample_path(operation.path));
            request
                .extensions_mut()
                .insert(super::ApiPrincipal::local(Vec::new(), None));
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{} {} did not reach the FB06 storage check",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn explicit_v1_rows_keep_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        let remote = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/api/v1/responses")
            .header("host", "example.com")
            .header("origin", "https://example.com")
            .body(Body::from("{}"))?;
        let response = app.clone().oneshot(remote).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let local = Request::builder()
            .extension(crate::connection_metadata::loopback())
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
            .extension(crate::connection_metadata::loopback())
            .method(Method::GET)
            .uri("/install/session")
            .header("host", "example.com")
            .header("origin", "https://example.com")
            .body(Body::empty())?;
        assert_eq!(
            app.clone().oneshot(remote).await?.status(),
            StatusCode::UNAUTHORIZED
        );
        let local = app
            .clone()
            .oneshot(local_request(Method::GET, "/install/session"))
            .await?;
        assert_eq!(local.status(), StatusCode::IM_A_TEAPOT);
        let implemented = app
            .clone()
            .oneshot(local_request(Method::POST, "/auth/login/dev-token"))
            .await?;
        assert_eq!(implemented.status(), StatusCode::IM_A_TEAPOT);
        let unrelated = app.oneshot(local_request(Method::GET, "/")).await?;
        assert_eq!(unrelated.status(), StatusCode::IM_A_TEAPOT);
        Ok(())
    }

    fn operation(method: &'static str, path: &'static str, state: State) -> Operation {
        Operation {
            family: Family::AgentApi,
            operation: "test",
            method,
            path,
            slice: "test",
            state,
            public: false,
            body_limit: 4_718_592,
        }
    }

    #[test]
    fn matching_prefers_literal_then_parameter_then_wildcard() {
        let operations = [
            operation("GET", "/api/items/*", State::ExplicitDispatch),
            operation("GET", "/api/items/:id/detail", State::Legacy),
            operation("GET", "/api/items/special/detail", State::Typed501),
        ];
        assert_eq!(
            matching(&Method::GET, "/api/items/special/detail", &operations)
                .map(|operation| operation.path),
            Some("/api/items/special/detail")
        );
        let operations = [
            operation("GET", "/api/items/*", State::Typed501),
            operation("GET", "/api/items/:id", State::Legacy),
        ];
        assert_eq!(
            matching(&Method::GET, "/api/items/special", &operations)
                .map(|operation| operation.path),
            Some("/api/items/:id")
        );
        let operations = [
            operation("GET", "/api/items/{identifier}", State::Legacy),
            operation("GET", "/api/items/special", State::Typed501),
        ];
        assert_eq!(
            matching(&Method::GET, "/api/items/special", &operations)
                .map(|operation| operation.path),
            Some("/api/items/special")
        );
        let operations = [
            operation("GET", "/api/items/*", State::Legacy),
            operation("GET", "/api/items/special", State::Typed501),
        ];
        assert_eq!(
            matching(&Method::GET, "/api/items/special", &operations)
                .map(|operation| operation.state),
            Some(State::Typed501)
        );
    }

    #[test]
    fn matching_prefers_real_dispatch_only_at_equal_specificity() {
        let operations = [
            operation("GET", "/api/items/special", State::Typed501),
            operation("GET", "/api/items/special", State::Legacy),
        ];
        assert_eq!(
            matching(&Method::GET, "/api/items/special", &operations)
                .map(|operation| operation.state),
            Some(State::Legacy)
        );
        let operations = [
            operation("GET", "/api/items/:id", State::Typed501),
            operation("GET", "/api/items/:id", State::ExplicitDispatch),
        ];
        assert_eq!(
            matching(&Method::GET, "/api/items/special", &operations)
                .map(|operation| operation.state),
            Some(State::ExplicitDispatch)
        );
    }

    #[test]
    fn wildcard_consumes_a_nonempty_remainder_and_must_be_terminal() {
        assert!(path_matches("/api/items/*", "/api/items/value"));
        assert!(path_matches("/api/items/*", "/api/items/value/more"));
        assert!(path_matches("/api/items/{*rest}", "/api/items/value"));
        assert!(!path_matches("/api/items/*", "/api/items/value/"));
        assert!(!path_matches("/api/items/{*rest}", "/api/items/value/"));
        assert!(!path_matches("/api/items/*", "/api/items/value//more"));
        assert!(!path_matches("/api/items/*", "/api/items/"));
        assert!(!path_matches("/api/items/*", "/api/items"));
        assert!(!path_matches("/api/items/*", "/api/items//"));
        assert!(!path_matches(
            "/api/items/{*rest}/tail",
            "/api/items/value/tail"
        ));
        assert!(!path_matches("/api/items/*/tail", "/api/items/value/tail"));
    }

    #[test]
    fn indexed_lookup_matches_the_linear_registry() {
        for operation in OPERATIONS {
            let sample = sample_path(operation.path);
            let paths = [
                sample.clone(),
                format!("{sample}/"),
                sample.replacen("value", "a%2Fb", 1),
                sample.replacen("value", "a%zz", 1),
                "/api/__route_index_absent__".to_owned(),
            ];
            for method in [
                Method::GET,
                Method::HEAD,
                Method::POST,
                Method::PUT,
                Method::PATCH,
                Method::DELETE,
            ] {
                for path in &paths {
                    assert_eq!(
                        find_decoded(&method, &DecodedPath::new(path.clone()))
                            .map(|operation| operation.operation),
                        find_in(&method, path, OPERATIONS).map(|operation| operation.operation),
                        "{method} {path}"
                    );
                }
            }
        }
    }

    #[test]
    fn indexed_lookup_matches_the_linear_registry_on_conflicts_and_methods() {
        let operations = [
            operation("GET", "/api/items/:id", State::Legacy),
            operation("GET", "/api/items/special", State::Legacy),
            operation("GET", "/api/items/*", State::Legacy),
            operation("GET", "/api/items/:id/detail", State::Legacy),
            operation("GET", "/api/items/{identifier}", State::Typed501),
            operation("POST", "/api/items/:id", State::Typed501),
            operation("ALL", "/api/fallback", State::Typed501),
            operation("ALL", "/api/items/:id", State::ExistingSurface),
        ];
        let index = RouteIndex::new(&operations, MatchRules::Parity, compare_specificity);
        let paths = [
            "/api/items/special",
            "/api/items/value",
            "/api/items/special/detail",
            "/api/items/value/detail",
            "/api/items/value/deeper",
            "/api/items/special/deeper",
            "/api/items/",
            "/api/items",
            "/api/items/value/",
            "/api/items/a%2Fb",
            "/api/items/a%20b",
            "/api/items/special%2Fdetail",
            "/api/items/a%2Fb/detail",
            "/api/items/a%zz",
            "/api/items/a%2",
            "/api/items/a%",
            "/api/fallback",
            "/api/fallback/deeper",
            "/api/absent",
        ];
        for method in [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ] {
            for path in paths {
                let indexed = DecodedPath::new(path.to_owned())
                    .segments()
                    .and_then(|segments| index.find(&method, segments))
                    .map(|operation| (operation.path, operation.state));
                let linear = find_in(&method, path, &operations)
                    .map(|operation| (operation.path, operation.state));
                assert_eq!(indexed, linear, "{method} {path}");
            }
        }
        let find = |method: &Method, path: &str| {
            DecodedPath::new(path.to_owned())
                .segments()
                .and_then(|segments| index.find(method, segments))
                .map(|operation| (operation.path, operation.state))
        };
        assert_eq!(
            find(&Method::GET, "/api/items/special"),
            Some(("/api/items/special", State::Legacy))
        );
        assert_eq!(
            find(&Method::GET, "/api/items/value/deeper"),
            Some(("/api/items/*", State::Legacy))
        );
        assert_eq!(find(&Method::GET, "/api/items/a%zz"), None);
        assert_eq!(
            find(&Method::HEAD, "/api/items/special"),
            Some(("/api/items/special", State::Legacy))
        );
        assert_eq!(
            find(&Method::POST, "/api/items/special"),
            Some(("/api/items/:id", State::ExistingSurface))
        );
        assert_eq!(
            find(&Method::PUT, "/api/items/value"),
            Some(("/api/items/:id", State::ExistingSurface))
        );
    }

    #[test]
    fn optional_segments_only_allow_the_trailing_path_to_be_absent() {
        assert!(path_matches("/api/items/:id?", "/api/items/value"));
        assert!(path_matches("/api/items/:id?", "/api/items"));
        assert!(path_matches("/api/items/{id?}", "/api/items"));
        assert!(!path_matches("/api/items/:id?", "/api/items/"));
        assert!(!path_matches("/api/items/{id?}", "/api/items/"));
        assert!(!path_matches("/api/items/:id?/detail", "/api/items/"));
        assert!(path_matches(
            "/api/items/:id?/detail",
            "/api/items/value/detail"
        ));
        assert!(!path_matches("/api/items/:id", "/api/items/"));
        assert!(path_matches("/api/items/:id?/:section?", "/api/items"));
        assert!(!path_matches("/api/items/:id?/:section?", "/api/items/"));
        assert!(!path_matches(
            "/api/items/:id?/:section?",
            "/api/items/value/detail/extra"
        ));
    }

    #[test]
    fn find_decodes_each_segment_without_splitting_encoded_separators() {
        let operations = [
            Operation {
                operation: "retrieve_run",
                ..operation("GET", "/api/v1/runs/{id}", State::Typed501)
            },
            Operation {
                operation: "retrieve_run_graph",
                ..operation("GET", "/api/v1/runs/{id}/graph", State::Typed501)
            },
            Operation {
                operation: "retrieve_item",
                ..operation("GET", "/api/items/{id}", State::Typed501)
            },
        ];
        for method in [Method::GET, Method::HEAD] {
            for path in [
                "/api/v1/runs/run%2Fgraph",
                "/api/v1/runs/run%2fgraph",
                "/api/v1/runs/run%5Cgraph",
            ] {
                assert_eq!(
                    find_in(&method, path, &operations).map(|operation| operation.path),
                    Some("/api/v1/runs/{id}"),
                    "{method} {path}"
                );
                assert_eq!(
                    find_in(&method, path, &operations).map(|operation| operation.operation),
                    Some("retrieve_run"),
                    "{method} {path}"
                );
            }
            for (path, expected_path, expected_operation) in [
                (
                    "/api/v1/runs/run%20name/graph",
                    "/api/v1/runs/{id}/graph",
                    "retrieve_run_graph",
                ),
                ("/api/items/a%20b", "/api/items/{id}", "retrieve_item"),
                ("/api/items/a%2Fb", "/api/items/{id}", "retrieve_item"),
            ] {
                assert_eq!(
                    find_in(&method, path, &operations).map(|operation| operation.path),
                    Some(expected_path),
                    "{method} {path}"
                );
                assert_eq!(
                    find_in(&method, path, &operations).map(|operation| operation.operation),
                    Some(expected_operation),
                    "{method} {path}"
                );
            }
        }
        assert!(find_in(&Method::GET, "/api/v1/runs/run%zz/graph", &operations).is_none());
        assert!(find_in(&Method::GET, "/api/v1/runs/run%", &operations).is_none());
        assert!(find_in(&Method::GET, "/api/v1/runs/run%0", &operations).is_none());
        assert!(!path_matches(
            "/api/v1/runs/{id}/graph",
            "/api/v1/runs/run%2Fgraph"
        ));
        assert!(path_matches(
            "/api/v1/runs/{id}",
            "/api/v1/runs/run%2Fgraph"
        ));
        assert!(path_matches("/api/items/{id}", "/api/items/a%2Fb"));
        assert!(!path_matches("/api/items/{id}", "/api/items/a%zz"));
    }

    #[tokio::test]
    async fn test_router_never_fabricates_a_status_for_non_typed_rows()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = typed501_router_for(OPERATIONS);
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state != State::Typed501)
        {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .extension(crate::connection_metadata::loopback())
                        .method(operation.method)
                        .uri(sample_path(operation.path))
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{} {} ({:?})",
                operation.method,
                operation.path,
                operation.state
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn production_dispatch_falls_through_for_every_legacy_and_existing_row()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        let mut checked = 0usize;
        for operation in OPERATIONS
            .iter()
            .filter(|operation| matches!(operation.state, State::Legacy | State::ExistingSurface))
        {
            let response = app
                .clone()
                .oneshot(local_request(
                    Method::from_bytes(operation.method.as_bytes())?,
                    &sample_path(operation.path),
                ))
                .await?;
            assert_eq!(
                response.status(),
                StatusCode::IM_A_TEAPOT,
                "{} {} ({:?}) must fall through to the existing router",
                operation.method,
                operation.path,
                operation.state
            );
            checked += 1;
        }
        assert!(
            checked > 0,
            "registry must contain Legacy/ExistingSurface rows"
        );
        Ok(())
    }

    #[tokio::test]
    async fn every_explicit_dispatch_row_has_a_real_handler()
    -> Result<(), Box<dyn std::error::Error>> {
        let app = fallback_router().layer(axum::middleware::from_fn(dispatch));
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == State::ExplicitDispatch)
        {
            assert!(matches!(operation.slice, "MA20" | "FB06"));
            let response = app
                .clone()
                .oneshot(local_request(
                    Method::from_bytes(operation.method.as_bytes())?,
                    &sample_path(operation.path),
                ))
                .await?;
            let expected = if operation.slice == "FB06" {
                StatusCode::INTERNAL_SERVER_ERROR
            } else if operation.operation == "CREATE_RESPONSE_ROUTE" {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            assert_eq!(
                response.status(),
                expected,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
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
        assert_eq!(
            find(&Method::HEAD, "/api/v1/runs/run%2Fgraph").map(|operation| operation.slice),
            Some("FB04")
        );
        assert_eq!(
            find(&Method::GET, "/api/v1/runs/run%2Fgraph").map(|operation| operation.path),
            Some("/api/v1/runs/{id}")
        );
        assert_eq!(
            find(&Method::GET, "/api/v1/runs/run%5Cgraph").map(|operation| operation.path),
            Some("/api/v1/runs/{id}")
        );
        assert_eq!(
            find(&Method::GET, "/api/v1/runs/run%2Fgraph%2Fsource").map(|operation| operation.path),
            Some("/api/v1/runs/{id}")
        );
        assert_eq!(
            find(&Method::GET, "/api/v1/runs/run%20name/graph").map(|operation| operation.slice),
            Some("FB03")
        );
    }
}

#[cfg(test)]
mod tests;
