use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use crate::units::contract::request_id::RequestId;
use crate::units::contract::{ApiError, ApiPrincipal, PrincipalKind, ProjectScope};
use axum::body::{Bytes, to_bytes};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::{HeaderMap, StatusCode, header, request::Parts};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use scarlett_runtime::api_runs::control::{
    Acknowledgement, Actor, Answer, Applied, Command, ControlError, ControlOutcome, ControlStore,
    DiffSummary, ForkOrigin, ForkTarget, Lineage, Question, QuestionId, ResultKind, Run, RunId,
    Scope, Timeline, TimelineEntry, execute, get_timeline, list_questions,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const BODY_LIMIT: usize = 64 * 1024;

pub const ROUTES: &[RouteMetadata] = &[
    RouteMetadata::new("cancelRun", "POST", "/api/v1/runs/{id}/cancel"),
    RouteMetadata::new("steerRun", "POST", "/api/v1/runs/{id}/steer"),
    RouteMetadata::new("interruptRun", "POST", "/api/v1/runs/{id}/interrupt"),
    RouteMetadata::new("startRun", "POST", "/api/v1/runs/{id}/start"),
    RouteMetadata::new("approveRun", "POST", "/api/v1/runs/{id}/approve"),
    RouteMetadata::new("denyRun", "POST", "/api/v1/runs/{id}/deny"),
    RouteMetadata::new("pauseRun", "POST", "/api/v1/runs/{id}/pause"),
    RouteMetadata::new("unpauseRun", "POST", "/api/v1/runs/{id}/unpause"),
    RouteMetadata::new("retryRun", "POST", "/api/v1/runs/{id}/retry"),
    RouteMetadata::new("rewindRun", "POST", "/api/v1/runs/{id}/rewind"),
    RouteMetadata::new("forkRun", "POST", "/api/v1/runs/{id}/fork"),
    RouteMetadata::new("getRunTimeline", "GET", "/api/v1/runs/{id}/timeline"),
    RouteMetadata::new("listRunQuestions", "GET", "/api/v1/runs/{id}/questions"),
    RouteMetadata::new(
        "submitRunAnswer",
        "POST",
        "/api/v1/runs/{id}/questions/{qid}/answer",
    ),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouteMetadata {
    pub operation: &'static str,
    pub method: &'static str,
    pub path: &'static str,
}

impl RouteMetadata {
    const fn new(operation: &'static str, method: &'static str, path: &'static str) -> Self {
        Self {
            operation,
            method,
            path,
        }
    }
}

#[derive(Clone)]
pub struct ControlContext {
    pub scope: Scope,
    pub actor: Actor,
}

impl ControlApi {
    async fn context(&self, parts: &Parts) -> Result<ControlContext, ApiError> {
        let Some(pool) = &self.pool else {
            return ControlContext::from_parts(parts);
        };
        let principal = ApiPrincipal::resolve(
            pool,
            &axum::extract::Request::from_parts(parts.clone(), axum::body::Body::empty()),
            jiff::Timestamp::now(),
        )
        .await?;
        let scope = ProjectScope::from_headers(pool, &principal, &parts.headers).await?;
        principal.confine_worker_dispatch(&parts.method, parts.uri.path())?;
        ControlContext::from_authenticated(&principal, &scope)
    }
}

impl<S> FromRequestParts<S> for ControlContext
where
    S: Send + Sync,
{
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let request_id = parts.extensions.get::<RequestId>().copied();
        Self::from_parts(parts).map_err(|error| error.encode_run_api(request_id))
    }
}

impl ControlContext {
    fn from_parts(parts: &Parts) -> Result<Self, ApiError> {
        if let Some(context) = parts.extensions.get::<ControlContext>() {
            return Ok(context.clone());
        }
        let principal = parts
            .extensions
            .get::<ApiPrincipal>()
            .ok_or_else(|| ApiError::from(ControlError::UserRequired))?;
        let project = parts
            .extensions
            .get::<ProjectScope>()
            .ok_or_else(|| ApiError::from(ControlError::NotFound))?;
        Self::from_authenticated(principal, project)
    }

    fn from_authenticated(
        principal: &ApiPrincipal,
        project: &ProjectScope,
    ) -> Result<Self, ApiError> {
        let scope = Scope::new(project.org_id(), project.project_id().to_string())
            .map_err(|_| ApiError::not_found("Run not found."))?;
        let actor = match principal.kind() {
            PrincipalKind::Worker { run_id, .. } => {
                let id = scarlett_runtime::api_runs::uuid_to_ulid(*run_id).to_string();
                Actor::Worker {
                    run_id: RunId::from_str(&id)?,
                    run_tools: principal.run_tools(),
                }
            }
            _ => Actor::User(principal.user_id().to_owned()),
        };
        Ok(Self { scope, actor })
    }
}

pub trait RunPresenter: Send + Sync + 'static {
    fn present<'a>(
        &'a self,
        scope: &'a Scope,
        run: &'a Run,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ControlError>> + Send + 'a>>;
}

#[derive(Clone)]
pub struct ControlApi {
    store: Arc<dyn ControlStore>,
    presenter: Arc<dyn RunPresenter>,
    pool: Option<sqlx::PgPool>,
}

impl ControlApi {
    pub fn new(store: Arc<dyn ControlStore>, presenter: Arc<dyn RunPresenter>) -> Self {
        Self {
            store,
            presenter,
            pool: None,
        }
    }

    pub fn production(
        store: Arc<dyn ControlStore>,
        presenter: Arc<dyn RunPresenter>,
        pool: sqlx::PgPool,
    ) -> Self {
        Self {
            store,
            presenter,
            pool: Some(pool),
        }
    }

    pub fn router(self) -> Router {
        Router::new()
            .route("/api/v1/runs/{id}/cancel", post(cancel))
            .route("/api/v1/runs/{id}/steer", post(steer))
            .route("/api/v1/runs/{id}/interrupt", post(interrupt))
            .route("/api/v1/runs/{id}/start", post(start))
            .route("/api/v1/runs/{id}/approve", post(approve))
            .route("/api/v1/runs/{id}/deny", post(deny))
            .route("/api/v1/runs/{id}/pause", post(pause))
            .route("/api/v1/runs/{id}/unpause", post(unpause))
            .route("/api/v1/runs/{id}/retry", post(retry))
            .route("/api/v1/runs/{id}/rewind", post(rewind))
            .route("/api/v1/runs/{id}/fork", post(fork))
            .route("/api/v1/runs/{id}/timeline", get(timeline))
            .route("/api/v1/runs/{id}/questions", get(questions))
            .route("/api/v1/runs/{id}/questions/{qid}/answer", post(answer))
            .with_state(self)
    }
}

pub fn routes(api: ControlApi) -> Router {
    let pool = api.pool.clone();
    let router = api
        .router()
        .layer(middleware::from_fn(crate::units::contract::request_id::layer));
    let Some(pool) = pool else {
        return router;
    };
    router.layer(middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let pool = pool.clone();
            async move {
                let request_id = request
                    .extensions()
                    .get::<RequestId>()
                    .copied()
                    .unwrap_or_default();
                let (mut parts, body) = request.into_parts();
                let principal = match ApiPrincipal::resolve(
                    &pool,
                    &axum::extract::Request::from_parts(parts.clone(), axum::body::Body::empty()),
                    jiff::Timestamp::now(),
                )
                .await
                {
                    Ok(principal) => principal,
                    Err(error) => return error.encode_run_api(Some(request_id)),
                };
                let scope =
                    match ProjectScope::from_headers(&pool, &principal, &parts.headers).await {
                        Ok(scope) => scope,
                        Err(error) => return error.encode_run_api(Some(request_id)),
                    };
                if let Err(error) =
                    principal.confine_worker_dispatch(&parts.method, parts.uri.path())
                {
                    return error.encode_run_api(Some(request_id));
                }
                parts.extensions.insert(principal);
                parts.extensions.insert(scope);
                next.run(axum::extract::Request::from_parts(parts, body))
                    .await
            }
        },
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SteerRequest {
    text: String,
    #[serde(default)]
    interrupt: bool,
    stage: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct InterruptRequest {
    stage: Option<String>,
    text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRequest {
    #[serde(default)]
    resume: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DenyRequest {
    reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetRequest {
    target: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AnswerRequest {
    Yes,
    No,
    Selected { option_key: String },
    MultiSelected { option_keys: Vec<String> },
    Text { text: String },
}

impl From<AnswerRequest> for Answer {
    fn from(value: AnswerRequest) -> Self {
        match value {
            AnswerRequest::Yes => Self::Yes,
            AnswerRequest::No => Self::No,
            AnswerRequest::Selected { option_key } => Self::Selected(option_key),
            AnswerRequest::MultiSelected { option_keys } => Self::MultiSelected(option_keys),
            AnswerRequest::Text { text } => Self::Text(text),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct PageQuery {
    #[serde(default, rename = "page[limit]")]
    limit: Option<String>,
    #[serde(default, rename = "page[offset]")]
    offset: Option<String>,
}

fn error(status: StatusCode, detail: impl Into<String>, code: Option<&'static str>) -> ApiError {
    match code {
        Some(code) => ApiError::with_code(status, detail, code),
        None => ApiError::new(status, detail),
    }
}

impl From<ControlError> for ApiError {
    fn from(error: ControlError) -> Self {
        match error {
            ControlError::UserRequired => Self::unauthorized(),
            ControlError::NotFound => Self::not_found("Run not found."),
            ControlError::InvalidRunId => Self::bad_request("Invalid run ID."),
            ControlError::Invalid { detail } => Self::bad_request(detail),
            ControlError::Conflict { detail, code } => {
                self::error(StatusCode::CONFLICT, detail, code)
            }
            ControlError::Unavailable { detail, code } => {
                self::error(StatusCode::SERVICE_UNAVAILABLE, detail, code)
            }
            ControlError::Unsupported { detail, code } => {
                self::error(StatusCode::NOT_IMPLEMENTED, detail, code)
            }
            ControlError::RevisionConflict => Self::new(
                StatusCode::CONFLICT,
                "run changed during control; retry the request",
            ),
            ControlError::ArchiveFailed { detail, .. } => {
                Self::new(StatusCode::MULTI_STATUS, detail)
            }
            ControlError::Store(detail) => Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail),
        }
    }
}

fn parse_id(value: &str) -> Result<RunId, ApiError> {
    RunId::from_str(value).map_err(|_| ApiError::bad_request("Invalid run ID."))
}

fn parse_question_id(value: &str) -> Result<QuestionId, ApiError> {
    QuestionId::from_str(value).map_err(|error| ApiError::bad_request(error.to_string()))
}

fn parse_body<T: DeserializeOwned>(bytes: &Bytes, required: bool) -> Result<Option<T>, ApiError> {
    if bytes.is_empty() {
        return if required {
            Err(ApiError::bad_request("Invalid request body"))
        } else {
            Ok(None)
        };
    }
    serde_json::from_slice(bytes)
        .map(Some)
        .map_err(|_| ApiError::bad_request("Invalid request body"))
}

async fn body(request: axum::extract::Request) -> Result<Bytes, ApiError> {
    to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| ApiError::bad_request("Invalid request body"))
}

fn expected_revision(headers: &HeaderMap) -> Result<Option<u64>, ApiError> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Ok(None);
    };
    let text = value
        .to_str()
        .map_err(|_| ApiError::bad_request("Invalid If-Match header"))?;
    let revision = text
        .trim()
        .trim_matches('"')
        .parse::<u64>()
        .map_err(|_| ApiError::bad_request("Invalid If-Match header"))?;
    Ok(Some(revision))
}

async fn apply(
    api: &ControlApi,
    context: &ControlContext,
    headers: &HeaderMap,
    id: &RunId,
    command: Command,
) -> Result<Applied, ApiError> {
    let expected_revision = expected_revision(headers)?;
    execute(
        api.store.as_ref(),
        &context.scope,
        id,
        &context.actor,
        command,
        expected_revision,
    )
    .await
    .map_err(ApiError::from)
}

async fn present(api: &ControlApi, context: &ControlContext, run: &Run) -> Result<Value, ApiError> {
    api.presenter
        .present(&context.scope, run)
        .await
        .map_err(ApiError::from)
}

fn applied_run(applied: &Applied) -> &Run {
    applied.inserted.as_ref().unwrap_or(&applied.run)
}

async fn run_response(
    api: &ControlApi,
    context: &ControlContext,
    applied: Applied,
    status: StatusCode,
) -> Result<Response, ApiError> {
    let body = present(api, context, applied_run(&applied)).await?;
    Ok((status, Json(body)).into_response())
}

async fn cancel(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let applied = apply(&api, &context, &headers, &id, Command::Cancel).await?;
        let status = match applied.result {
            ResultKind::Accepted => StatusCode::ACCEPTED,
            _ => StatusCode::OK,
        };
        run_response(&api, &context, applied, status).await
    }
    .await;
    finish(result, request_id)
}

async fn steer(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let bytes = body(request).await?;
        let input: SteerRequest = parse_body(&bytes, true)?
            .ok_or_else(|| ApiError::bad_request("Invalid request body"))?;
        let command = Command::Steer {
            text: input.text,
            stage: input.stage,
            interrupt: input.interrupt,
        };
        let applied = apply(&api, &context, &headers, &id, command).await?;
        acknowledgement(applied)
    }
    .await;
    finish(result, request_id)
}

async fn interrupt(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let bytes = body(request).await?;
        let input: InterruptRequest = parse_body(&bytes, false)?.unwrap_or_default();
        let applied = apply(
            &api,
            &context,
            &headers,
            &id,
            Command::Interrupt {
                text: input.text,
                stage: input.stage,
            },
        )
        .await?;
        acknowledgement(applied)
    }
    .await;
    finish(result, request_id)
}

fn acknowledgement(applied: Applied) -> Result<Response, ApiError> {
    let ResultKind::Control(Acknowledgement { outcome, stage }) = applied.result else {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "control operation returned an invalid result",
        ));
    };
    let outcome = match outcome {
        ControlOutcome::Delivered => "delivered",
        ControlOutcome::Pending => "pending",
    };
    let mut body = json!({ "outcome": outcome });
    if let Some(stage) = stage {
        body["stage"] = json!(stage);
    }
    Ok((StatusCode::ACCEPTED, Json(body)).into_response())
}

async fn start(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let bytes = body(request).await?;
        let input: StartRequest = parse_body(&bytes, false)?.unwrap_or_default();
        let applied = apply(
            &api,
            &context,
            &headers,
            &id,
            Command::Start {
                resume: input.resume,
            },
        )
        .await?;
        run_response(&api, &context, applied, StatusCode::OK).await
    }
    .await;
    finish(result, request_id)
}

async fn approve(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    simple_run(
        api,
        id,
        headers,
        context,
        request_id,
        Command::Approve,
        StatusCode::OK,
    )
    .await
}

async fn deny(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let bytes = body(request).await?;
        let input: DenyRequest = parse_body(&bytes, false)?.unwrap_or_default();
        let applied = apply(
            &api,
            &context,
            &headers,
            &id,
            Command::Deny {
                reason: input.reason,
            },
        )
        .await?;
        run_response(&api, &context, applied, StatusCode::OK).await
    }
    .await;
    finish(result, request_id)
}

async fn pause(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    simple_run(
        api,
        id,
        headers,
        context,
        request_id,
        Command::Pause,
        StatusCode::OK,
    )
    .await
}

async fn unpause(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    simple_run(
        api,
        id,
        headers,
        context,
        request_id,
        Command::Unpause,
        StatusCode::OK,
    )
    .await
}

async fn simple_run(
    api: ControlApi,
    id: String,
    headers: HeaderMap,
    context: ControlContext,
    request_id: RequestId,
    command: Command,
    status: StatusCode,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let applied = apply(&api, &context, &headers, &id, command).await?;
        run_response(&api, &context, applied, status).await
    }
    .await;
    finish(result, request_id)
}

async fn retry(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let new_id = RunId::new().ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not allocate run id",
            )
        })?;
        let applied = apply(&api, &context, &headers, &id, Command::Retry { new_id }).await?;
        run_response(&api, &context, applied, StatusCode::CREATED).await
    }
    .await;
    finish(result, request_id)
}

async fn rewind(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    lineage(api, id, headers, context, request_id, request, true).await
}

async fn fork(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    lineage(api, id, headers, context, request_id, request, false).await
}

async fn lineage(
    api: ControlApi,
    id: String,
    headers: HeaderMap,
    context: ControlContext,
    request_id: RequestId,
    request: axum::extract::Request,
    rewind: bool,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let bytes = body(request).await?;
        let input: TargetRequest = parse_body(&bytes, false)?.unwrap_or_default();
        let target = input
            .target
            .as_deref()
            .map(ForkTarget::from_str)
            .transpose()
            .map_err(ApiError::from)?;
        let new_id = RunId::new().ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not allocate run id",
            )
        })?;
        let command = if rewind {
            Command::Rewind { new_id, target }
        } else {
            Command::Fork { new_id, target }
        };
        match execute(
            api.store.as_ref(),
            &context.scope,
            &id,
            &context.actor,
            command,
            expected_revision(&headers)?,
        )
        .await
        {
            Ok(applied) => lineage_response(applied, rewind),
            Err(ControlError::ArchiveFailed {
                mut applied,
                detail,
            }) => {
                if let ResultKind::Lineage(lineage) = &mut applied.result {
                    lineage.archived = Some(false);
                    lineage.archive_error = Some(detail);
                }
                lineage_response(applied, true)
            }
            Err(error) => Err(error.into()),
        }
    }
    .await;
    finish(result, request_id)
}

fn lineage_response(applied: Applied, rewind: bool) -> Result<Response, ApiError> {
    let ResultKind::Lineage(lineage) = applied.result else {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "lineage operation returned an invalid result",
        ));
    };
    let Lineage {
        source_run_id,
        new_run_id,
        target,
        checkpoint_sha,
        execution,
        firing,
        rerun_last,
        archived,
        archive_error,
    } = lineage;
    let mut body = json!({
        "source_run_id": source_run_id.as_str(),
        "new_run_id": new_run_id.as_str(),
        "target": target,
        "checkpoint_sha": checkpoint_sha,
        "execution": execution,
        "firing": firing,
    });
    let status = if rewind {
        body["archived"] = json!(archived.unwrap_or(false));
        body["archive_error"] = json!(archive_error);
        if archive_error.is_some() {
            StatusCode::MULTI_STATUS
        } else {
            StatusCode::OK
        }
    } else {
        body["rerun_last"] = json!(rerun_last);
        StatusCode::OK
    };
    Ok((status, Json(body)).into_response())
}

async fn timeline(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let timeline = get_timeline(api.store.as_ref(), &context.scope, &id, &context.actor)
            .await
            .map_err(ApiError::from)?;
        Ok((StatusCode::OK, Json(timeline_body(&timeline))).into_response())
    }
    .await;
    finish(result, request_id)
}

fn timeline_body(timeline: &Timeline) -> Value {
    json!({
        "entries": timeline.entries.iter().map(timeline_entry).collect::<Vec<_>>(),
        "forked_from": timeline.forked_from.as_ref().map(fork_origin),
    })
}

fn timeline_entry(entry: &TimelineEntry) -> Value {
    json!({
        "ordinal": entry.ordinal,
        "checkpoint_seq": entry.checkpoint_seq,
        "execution": entry.execution,
        "firing": entry.firing,
        "attempt": entry.attempt,
        "node_name": entry.node_name,
        "visit": entry.visit,
        "stage": entry.stage,
        "workspace": entry.workspace,
        "run_commit_sha": entry.run_commit_sha,
        "diff_summary": entry.diff_summary.as_ref().map(diff_summary),
    })
}

fn diff_summary(summary: &DiffSummary) -> Value {
    json!({
        "files_changed": summary.files_changed,
        "additions": summary.additions,
        "deletions": summary.deletions,
    })
}

fn fork_origin(origin: &ForkOrigin) -> Value {
    json!({
        "source_run_id": origin.source_run_id.as_str(),
        "execution": origin.execution,
        "firing": origin.firing,
        "rerun_last": origin.rerun_last,
    })
}

async fn questions(
    State(api): State<ControlApi>,
    Path(id): Path<String>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let query: PageQuery = serde_urlencoded(query.as_deref().unwrap_or_default())?;
        let limit = page_number(query.limit.as_deref(), 20)?.clamp(1, 100);
        let offset = page_number(query.offset.as_deref(), 0)?.min(1_000_000);
        let page = list_questions(
            api.store.as_ref(),
            &context.scope,
            &id,
            &context.actor,
            limit,
            offset,
        )
        .await
        .map_err(ApiError::from)?;
        let data = page
            .data
            .iter()
            .map(question_body)
            .collect::<Result<Vec<_>, _>>()
            .map_err(ApiError::from)?;
        Ok((
            StatusCode::OK,
            Json(json!({
                "data": data,
                "meta": { "has_more": page.has_more, "total": page.total },
            })),
        )
            .into_response())
    }
    .await;
    finish(result, request_id)
}

fn serde_urlencoded<T: DeserializeOwned>(query: &str) -> Result<T, ApiError> {
    let mut values = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        values.insert(key.into_owned(), value.into_owned());
    }
    let value = serde_json::to_value(values).map_err(|_| ApiError::bad_request("Invalid query"))?;
    serde_json::from_value(value).map_err(|_| ApiError::bad_request("Invalid query"))
}

fn page_number(value: Option<&str>, default: u32) -> Result<u32, ApiError> {
    value
        .map(|value| {
            value
                .parse::<u32>()
                .map_err(|_| ApiError::bad_request("Invalid pagination"))
        })
        .transpose()
        .map(|value| value.unwrap_or(default))
}

fn question_body(question: &Question) -> Result<Value, ControlError> {
    serde_json::to_value(question).map_err(|_| ControlError::Store("question encoding".into()))
}

async fn answer(
    State(api): State<ControlApi>,
    Path((id, qid)): Path<(String, String)>,
    headers: HeaderMap,
    context: ControlContext,
    Extension(request_id): Extension<RequestId>,
    request: axum::extract::Request,
) -> Response {
    let result = async {
        let id = parse_id(&id)?;
        let qid = parse_question_id(&qid)?;
        let bytes = body(request).await?;
        let input: AnswerRequest = parse_body(&bytes, true)?
            .ok_or_else(|| ApiError::bad_request("Invalid request body"))?;
        let applied = apply(
            &api,
            &context,
            &headers,
            &id,
            Command::Answer {
                question: qid,
                answer: input.into(),
            },
        )
        .await?;
        if applied.result != ResultKind::Answered {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "answer operation returned an invalid result",
            ));
        }
        Ok(StatusCode::NO_CONTENT.into_response())
    }
    .await;
    finish(result, request_id)
}

fn finish(result: Result<Response, ApiError>, request_id: RequestId) -> Response {
    match result {
        Ok(mut response) => {
            if let Ok(value) = axum::http::HeaderValue::from_str(&request_id.render()) {
                response
                    .headers_mut()
                    .insert(crate::units::contract::request_id::HEADER, value);
            }
            response
        }
        Err(error) => error.encode_run_api(Some(request_id)),
    }
}

#[cfg(test)]
#[path = "control-tests.rs"]
mod tests;
