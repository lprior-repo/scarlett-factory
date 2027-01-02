use std::future::Future;
use std::sync::Arc;

use futures::StreamExt as _;
use uuid::Uuid;

use axum::body::{Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::BytesMut;
use jiff::Timestamp;
use serde::Serialize;

use super::github::GithubClient;
use super::pull_requests::{
    ApiError, ApiErrorKind, CreateRunPullRequestRequest, LinkRunPullRequestRequest,
    MergeRunPullRequestRequest, PullRequestService,
};
use super::store::{
    CreateValidationError, PullRequestCreation, PullRequestStore, RunFacade, RunFacadeError,
    RunPullRequestInputs, RunScope,
};
use super::webhook;
use super::webhook::GithubWebhookPorts;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteMetadata {
    pub operation: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub project_scoped: bool,
}

pub const ROUTE_METADATA: [RouteMetadata; 9] = [
    RouteMetadata {
        operation: "receiveGithubWebhook",
        method: "POST",
        path: "/api/v1/webhooks/github",
        project_scoped: false,
    },
    RouteMetadata {
        operation: "createRunPullRequest",
        method: "POST",
        path: "/api/v1/runs/{id}/pull_request",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "linkRunPullRequest",
        method: "PUT",
        path: "/api/v1/runs/{id}/pull_request",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "unlinkRunPullRequest",
        method: "DELETE",
        path: "/api/v1/runs/{id}/pull_request",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "getRunPullRequest",
        method: "GET",
        path: "/api/v1/runs/{id}/pull_request",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "getRunPullRequestCreation",
        method: "GET",
        path: "/api/v1/runs/{id}/pull_request/creation",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "mergeRunPullRequest",
        method: "POST",
        path: "/api/v1/runs/{id}/pull_request/merge",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "closeRunPullRequest",
        method: "POST",
        path: "/api/v1/runs/{id}/pull_request/close",
        project_scoped: true,
    },
    RouteMetadata {
        operation: "getGithubRepo",
        method: "GET",
        path: "/api/v1/repos/github/{owner}/{name}",
        project_scoped: true,
    },
];

pub fn route_metadata() -> &'static [RouteMetadata] {
    &ROUTE_METADATA
}

#[derive(Clone)]
pub struct RunApiHttp<R, G> {
    runs: R,
    store: PullRequestStore,
    github: Option<G>,
    webhook_secret: Arc<str>,
    webhook_ports: Arc<dyn GithubWebhookPorts>,
    clock: fn() -> Timestamp,
}

impl<R, G> RunApiHttp<R, G> {
    pub fn new(
        runs: R,
        store: PullRequestStore,
        github: Option<G>,
        webhook_secret: impl Into<String>,
        webhook_ports: Arc<dyn GithubWebhookPorts>,
    ) -> Self {
        Self {
            runs,
            store,
            github,
            webhook_secret: Arc::from(webhook_secret.into()),
            webhook_ports,
            clock: Timestamp::now,
        }
    }

    pub fn with_clock(mut self, clock: fn() -> Timestamp) -> Self {
        self.clock = clock;
        self
    }

    fn service(&self, project_id: Option<String>) -> PullRequestService<ProjectRuns<R>, G>
    where
        R: RunFacade + Clone,
        G: GithubClient + Clone,
    {
        PullRequestService::new(
            ProjectRuns {
                inner: self.runs.clone(),
                project_id,
            },
            self.store.clone(),
            self.github.clone(),
        )
        .with_clock(self.clock)
    }
}

struct ProjectRuns<R> {
    inner: R,
    project_id: Option<String>,
}

impl<R> RunFacade for ProjectRuns<R>
where
    R: RunFacade,
{
    fn scope(
        &self,
        external_run_id: &str,
    ) -> impl Future<Output = Result<RunScope, RunFacadeError>> + Send {
        let pending = self.inner.scope(external_run_id);
        let project_id = self.project_id.clone();
        async move {
            let scope = pending.await?;
            if project_id
                .as_deref()
                .is_some_and(|expected| expected != scope.project_id.as_str())
            {
                Err(RunFacadeError::NotFound)
            } else {
                Ok(scope)
            }
        }
    }

    fn pull_request_inputs(
        &self,
        scope: &RunScope,
        force: bool,
    ) -> impl Future<Output = Result<RunPullRequestInputs, CreateValidationError>> + Send {
        self.inner.pull_request_inputs(scope, force)
    }

    fn default_model(&self) -> impl Future<Output = Result<String, RunFacadeError>> + Send {
        self.inner.default_model()
    }

    fn creation_requester(&self) -> Option<&str> {
        self.inner.creation_requester()
    }

    fn approved_creation_target(&self) -> Option<&crate::pg::source_control_target::SourceControlTarget> {
        self.inner.approved_creation_target()
    }

    fn enqueue_pull_request_creation(
        &self,
        scope: &RunScope,
        requested_at: Timestamp,
    ) -> impl Future<Output = Result<(), RunFacadeError>> + Send {
        self.inner
            .enqueue_pull_request_creation(scope, requested_at)
    }
}

pub fn router<R, G>(state: RunApiHttp<R, G>) -> Router
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    Router::new()
        .route(
            "/api/v1/webhooks/github",
            post(receive_github_webhook::<R, G>).layer(DefaultBodyLimit::max(10 * 1024 * 1024)),
        )
        .route(
            "/api/v1/runs/{id}/pull_request",
            get(get_run_pull_request::<R, G>)
                .post(create_run_pull_request::<R, G>)
                .put(link_run_pull_request::<R, G>)
                .delete(unlink_run_pull_request::<R, G>),
        )
        .route(
            "/api/v1/runs/{id}/pull_request/creation",
            get(get_run_pull_request_creation::<R, G>),
        )
        .route(
            "/api/v1/runs/{id}/pull_request/merge",
            post(merge_run_pull_request::<R, G>),
        )
        .route(
            "/api/v1/runs/{id}/pull_request/close",
            post(close_run_pull_request::<R, G>),
        )
        .route(
            "/api/v1/repos/github/{owner}/{name}",
            get(get_github_repo::<R, G>),
        )
        .layer(axum::middleware::from_fn(request_context))
        .with_state(Arc::new(state))
}

async fn request_context(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let request_id = Uuid::new_v4().to_string();
    let Ok(request_id_header) = HeaderValue::from_str(&request_id) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("x-request-id", request_id_header);
    with_request_id(response, request_id).await
}

async fn with_request_id(response: Response, request_id: String) -> Response {
    if !response.status().is_client_error() && !response.status().is_server_error() {
        return response;
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
        });
    if !content_type {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let mut stream = body.into_data_stream();
    let mut buffered = BytesMut::new();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => buffered.extend_from_slice(&chunk),
            Err(error) => {
                parts.headers.remove(header::CONTENT_LENGTH);
                let prefix = futures::stream::iter([Ok::<Bytes, axum::Error>(
                    std::mem::take(&mut buffered).freeze(),
                )]);
                let remainder = futures::stream::once(async move { Err(error) }).chain(stream);
                return Response::from_parts(parts, Body::from_stream(prefix.chain(remainder)));
            }
        }
    }
    let bytes = buffered.freeze();
    let mut value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(_) => return Response::from_parts(parts, Body::from(bytes)),
    };
    let Some(errors) = value
        .get_mut("errors")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    for error in errors {
        if let Some(error) = error.as_object_mut() {
            error.insert(
                "request_id".to_owned(),
                serde_json::Value::String(request_id.clone()),
            );
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "request_id".to_owned(),
            serde_json::Value::String(request_id),
        );
    }
    let bytes = serde_json::to_vec(&value).map(Bytes::from).unwrap_or(bytes);
    match HeaderValue::from_str(&bytes.len().to_string()) {
        Ok(value) => {
            parts.headers.insert(header::CONTENT_LENGTH, value);
        }
        Err(_) => {
            parts.headers.remove(header::CONTENT_LENGTH);
        }
    }
    Response::from_parts(parts, Body::from(bytes))
}

pub async fn receive_github_webhook<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    webhook::receive(
        &state.webhook_secret,
        &headers,
        body,
        state.webhook_ports.as_ref(),
    )
    .await
}

pub async fn create_run_pull_request<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<CreateRunPullRequestRequest>, JsonRejection>,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    let request = match json_body(body) {
        Ok(request) => request,
        Err(error) => return error_response(error),
    };
    match state.service(Some(project_id)).create(&id, request).await {
        Ok((status, creation)) => creation_response(&id, status, creation),
        Err(error) => error_response(error),
    }
}

pub async fn link_run_pull_request<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<LinkRunPullRequestRequest>, JsonRejection>,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    let request = match json_body(body) {
        Ok(request) => request,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).link(&id, request).await)
}

pub async fn unlink_run_pull_request<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).unlink(&id).await)
}

pub async fn get_run_pull_request<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).get(&id).await)
}

pub async fn get_run_pull_request_creation<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).creation(&id).await)
}

pub async fn merge_run_pull_request<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<MergeRunPullRequestRequest>, JsonRejection>,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    let request = match json_body(body) {
        Ok(request) => request,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).merge(&id, request).await)
}

pub async fn close_run_pull_request<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match run_project(&headers, &id) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).close(&id).await)
}

pub async fn get_github_repo<R, G>(
    State(state): State<Arc<RunApiHttp<R, G>>>,
    Path((owner, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response
where
    R: RunFacade + Clone,
    G: GithubClient + Clone,
{
    let project_id = match project_id(&headers) {
        Ok(project_id) => project_id,
        Err(error) => return error_response(error),
    };
    json_response(state.service(Some(project_id)).repo(&owner, &name).await)
}

fn run_project(headers: &HeaderMap, id: &str) -> Result<String, ApiError> {
    id.parse::<ulid::Ulid>()
        .map_err(|_| bad_request("Invalid run ID."))?;
    project_id(headers)
}

fn project_id(headers: &HeaderMap) -> Result<String, ApiError> {
    let value = headers
        .get("x-scarlett-project")
        .ok_or_else(project_required)?;
    let value = value
        .to_str()
        .map_err(|_| bad_request("Invalid X-Scarlett-Project header."))?
        .trim();
    if value.is_empty() {
        return Err(project_required());
    }
    Ok(value.to_owned())
}

fn project_required() -> ApiError {
    ApiError {
        status: ApiErrorKind::BadRequest,
        code: Some("project_required".to_owned()),
        detail: "Missing required X-Scarlett-Project header.".to_owned(),
    }
}

fn json_body<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(value)| value)
        .map_err(|error| bad_request(error.body_text()))
}

fn bad_request(detail: impl Into<String>) -> ApiError {
    ApiError {
        status: ApiErrorKind::BadRequest,
        code: None,
        detail: detail.into(),
    }
}

fn json_response<T>(result: Result<T, ApiError>) -> Response
where
    T: Serialize,
{
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => error_response(error),
    }
}

fn creation_response(id: &str, status: u16, creation: PullRequestCreation) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(creation)).into_response();
    if status == StatusCode::ACCEPTED {
        let location = format!("/api/v1/runs/{id}/pull_request/creation");
        let Ok(location) = HeaderValue::from_str(&location) else {
            return error_response(bad_request("Invalid run id."));
        };
        response.headers_mut().insert(header::LOCATION, location);
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    }
    response
}

#[derive(Serialize)]
struct ErrorBody {
    errors: Vec<ErrorEntry>,
}

#[derive(Serialize)]
struct ErrorEntry {
    status: String,
    title: String,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
}

fn error_response(error: ApiError) -> Response {
    let status = match error.status {
        ApiErrorKind::BadRequest => StatusCode::BAD_REQUEST,
        ApiErrorKind::NotFound => StatusCode::NOT_FOUND,
        ApiErrorKind::Conflict => StatusCode::CONFLICT,
        ApiErrorKind::IntegrationUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        ApiErrorKind::BadGateway => StatusCode::BAD_GATEWAY,
        ApiErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let body = ErrorBody {
        errors: vec![ErrorEntry {
            status: status.as_u16().to_string(),
            title: status.canonical_reason().unwrap_or("Unknown").to_owned(),
            detail: error.detail,
            code: error.code,
        }],
    };
    (status, Json(body)).into_response()
}

#[cfg(test)]
#[path = "http-tests.rs"]
mod tests;
