use super::common::{SOURCE_SLOTS, source_body, source_scope};
use super::*;
use axum::body::Body;
use serde::Deserialize;
use tokio::sync::SemaphorePermit;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    source: String,
    request_id: String,
    approved: bool,
}

struct PreparedStart {
    request_id: Uuid,
    calculation: owner::PreparedCalculation,
}

async fn validated(
    body: Body,
) -> Result<Result<(PreparedStart, SemaphorePermit<'static>), owner::SourceDiagnostic>, StatusCode>
{
    let permit = SOURCE_SLOTS
        .try_acquire()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let start: Start = source_body(body).await?;
    let request_id = Uuid::parse_str(&start.request_id).map_err(|_| StatusCode::BAD_REQUEST)?;
    if !start.approved || request_id.to_string() != start.request_id {
        return Err(StatusCode::BAD_REQUEST);
    }
    tokio::task::spawn_blocking(move || {
        owner::PreparedCalculation::prepare_with_diagnostics(start.source).map(|calculation| {
            (
                PreparedStart {
                    request_id,
                    calculation,
                },
                permit,
            )
        })
    })
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

async fn enqueue(
    pool: &PgPool,
    project: &str,
    start: PreparedStart,
    headers: &HeaderMap,
) -> Response {
    let key = format!("web:{}", start.request_id);
    match owner::start_calculation(pool, project, &key, start.calculation).await {
        Ok(run_id) => native_json(StatusCode::ACCEPTED, json!({"run_id": run_id}), headers),
        Err(sqlx::Error::Protocol(message)) if message == "start conflict" => {
            failure(StatusCode::CONFLICT, "Start request conflicts", headers)
        }
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Flow start unavailable",
            headers,
        ),
    }
}

async fn authorized_start(
    pool: &PgPool,
    org: &str,
    project: &str,
    body: Body,
    headers: &HeaderMap,
) -> Response {
    if let Err(error) = authorize_project(pool, org, project).await {
        return match error {
            sqlx::Error::RowNotFound => {
                failure(StatusCode::NOT_FOUND, "Project not found", headers)
            }
            _ => failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Flow start unavailable",
                headers,
            ),
        };
    }
    if let Some(reason) = crate::run_engine::refusal() {
        return failure(StatusCode::SERVICE_UNAVAILABLE, reason, headers);
    }
    let (start, _permit) = match validated(body).await {
        Ok(Ok(start)) => start,
        Ok(Err(error)) => {
            return failure(
                StatusCode::UNPROCESSABLE_ENTITY,
                &error.browser_message(),
                headers,
            );
        }
        Err(status) => return failure(status, "Could not start workflow", headers),
    };
    enqueue(pool, project, start, headers).await
}

pub(in super::super) async fn start(
    Extension(storage): Extension<ProjectReads>,
    Path(project): Path<String>,
    request: Request,
) -> Response {
    let org = match source_scope(&request, &project) {
        Ok(org) => org,
        Err(response) => return private(response),
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let response = match tokio::time::timeout(
        READ_TIMEOUT,
        authorized_start(&storage.pool, &org, &project, body, headers),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Flow start timed out",
            headers,
        ),
    };
    private(response)
}
