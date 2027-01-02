#![forbid(unsafe_code)]

use axum::extract::{Extension, Request};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use super::background_tasks_api::{BackgroundTaskReads, get_task, list_tasks};
use super::{ProjectReads, add_cors};

#[path = "schedules-project-scoped.rs"]
pub(crate) mod schedules;

pub(crate) use schedules::{SCHEDULE_DRAIN_BUDGET, ScheduleDispatch};

pub(crate) async fn run_schedules_contract(
    projects: ProjectReads,
    shutdown: tokio::sync::watch::Receiver<bool>,
    dispatch: ScheduleDispatch,
) -> u64 {
    schedules::run_due(projects, shutdown, dispatch).await
}

pub(super) async fn handle(
    Extension(projects): Extension<ProjectReads>,
    task_reads: Option<Extension<BackgroundTaskReads>>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    let method = request.method();
    if let Some(scope) = request.extensions().get::<super::contract::ProjectScope>() {
        let reads = task_reads.map_or_else(BackgroundTaskReads::default, |Extension(reads)| reads);
        let headers = request.headers();
        if method == Method::GET && path == "/api/background-tasks" {
            let query = request.uri().query().unwrap_or_default();
            return list_tasks(&projects.pool, reads, query, headers, scope).await;
        }
        if method == Method::GET && path.starts_with("/api/background-tasks/") && path != "/api/background-tasks/stream" {
            return get_task(&projects.pool, reads, path, headers, scope).await;
        }
        return schedules::handle(projects, request).await;
    }
    let scoped_route = path == "/api/schedules" || path.starts_with("/api/schedules/")
        || path == "/api/background-tasks/stream"
        || (method == Method::POST && path.starts_with("/api/background-tasks/") && path.ends_with("/resume"));
    match super::contract::authorize_request(&projects.pool, &request).await {
        Ok((principal, scope)) if scoped_route => {
            let mut request = request;
            request.extensions_mut().insert(principal);
            request.extensions_mut().insert(scope);
            schedules::handle(projects, request).await
        }
        Ok(_) => plain_not_found(request.headers()),
        Err(error) => error.encode_agent_api(),
    }
}

fn plain_not_found(headers: &axum::http::HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    add_cors(headers, response.headers_mut());
    response
}
