use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use scarlett_runtime::api_runs::{ApiRunError, Scope};
use scarlett_scrub::{Policy, Redactor};
use serde_json::Value;

use super::super::parity::{ApiError, ApiPrincipal, ProjectScope};
use super::super::ProjectReads;

mod attach;
mod events;
mod logs;
mod stages;

mod operations;
pub(crate) use operations::OPERATIONS;

pub(crate) struct Context {
    pub pool: sqlx::PgPool,
    pub scope: ProjectScope,
}

impl Context {
    pub fn run_scope(&self) -> Result<Scope, ApiError> {
        Scope::new(self.scope.org_id(), self.scope.project_id().to_string()).map_err(runtime)
    }
}

pub(crate) async fn dispatch(request: Request, path: &str) -> Response {
    if path == "/api/v1/attach" {
        return match global_context(&request) {
            Ok(pool) => match attach::global(&request, &pool).await {
                Ok(response) => response,
                Err(error) => error.encode_fabro(None),
            },
            Err(error) => error.encode_fabro(None),
        };
    }
    match context(&request) {
        Ok(context) => route(request, path, context).await,
        Err(error) => error.encode_fabro(None),
    }
}

fn global_context(request: &Request) -> Result<sqlx::PgPool, ApiError> {
    let storage = request
        .extensions()
        .get::<ProjectReads>()
        .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Project lookup failed"))?;
    let principal = request
        .extensions()
        .get::<ApiPrincipal>()
        .ok_or_else(ApiError::unauthorized)?;
    principal.require_user()?;
    Ok(storage.pool.clone())
}

fn context(request: &Request) -> Result<Context, ApiError> {
    let storage = request
        .extensions()
        .get::<ProjectReads>()
        .ok_or_else(|| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Project lookup failed"))?;
    let principal = request
        .extensions()
        .get::<ApiPrincipal>()
        .cloned()
        .ok_or_else(ApiError::unauthorized)?;
    let scope = request
        .extensions()
        .get::<ProjectScope>()
        .cloned()
        .ok_or_else(|| ApiError::bad_request("Select a project with X-Scarlett-Project."))?;
    Ok(Context {
        pool: storage.pool.clone(),
        scope,
    })
}

async fn route(request: Request, path: &str, context: Context) -> Response {
    let segments = path.split('/').collect::<Vec<_>>();
    let result = match segments.as_slice() {
        ["", "api", "v1", "runs", _id, "state"] => Err(ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "getRunState requires durable Fabro admission metadata",
        )),
        ["", "api", "v1", "runs", id, "logs"] => logs::run(&request, &context, id).await,
        ["", "api", "v1", "runs", id, "events"] => events::list(&request, &context, id).await,
        ["", "api", "v1", "runs", id, "attach"] => events::attach(&request, &context, id).await,
        ["", "api", "v1", "runs", id, "stages"] => stages::list(&request, &context, id).await,
        ["", "api", "v1", "runs", id, "stages", stage, "logs", "output"] => {
            logs::command(&request, &context, id, stage).await
        }
        ["", "api", "v1", "runs", id, "stages", stage, "context-window"] => {
            stages::context_window(&request, &context, id, stage).await
        }
        _ => Err(ApiError::not_found("Not found")),
    };
    match result {
        Ok(response) => response,
        Err(error) => error.encode_fabro(None),
    }
}

pub(crate) fn run_id(value: &str) -> Result<uuid::Uuid, ApiError> {
    let ulid = value
        .parse::<ulid::Ulid>()
        .map_err(|error| ApiError::bad_request(format!("invalid run ID: {error}")))?;
    Ok(scarlett_runtime::api_runs::ulid_to_uuid(ulid))
}

pub(crate) fn runtime(error: ApiRunError) -> ApiError {
    match error {
        ApiRunError::NotFound => ApiError::not_found("Run not found."),
        ApiRunError::Invalid(name) => ApiError::bad_request(format!("invalid {name}")),
        ApiRunError::TooLarge(name) => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("{name} is too large"),
        ),
        other => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
    }
}

pub(crate) fn database(error: sqlx::Error) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

pub(crate) fn json(value: Value) -> Response {
    axum::Json(value).into_response()
}

pub(crate) fn redactor(headers: &HeaderMap) -> Option<Redactor> {
    Redactor::from_env(Policy::Secrets)
        .ok()
        .map(|redactor| redactor.for_client(headers))
}

pub(crate) fn internal(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}
