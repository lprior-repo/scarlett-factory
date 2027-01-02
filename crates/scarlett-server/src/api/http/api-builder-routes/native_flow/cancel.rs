use super::*;
use axum::body::to_bytes;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancellation {
    execution: i32,
}

pub(super) fn cancel_scope(request: &Request, project: String, run: &str) -> Result<Scope, Response> {
    super::require_project_scope(request, &project)?;
    let headers = request.headers();
    let auth = request_auth::resolve_request_auth(request)
        .map_err(|_| failure(StatusCode::UNAUTHORIZED, "unauthorized", headers))?;
    if project.is_empty() || project.len() > 128 || project.contains('\0') {
        return Err(failure(StatusCode::BAD_REQUEST, "Invalid project", headers));
    }
    if request.uri().query().is_some() {
        return Err(failure(
            StatusCode::BAD_REQUEST,
            "Unexpected query",
            headers,
        ));
    }
    let run = Uuid::parse_str(run)
        .map_err(|_| failure(StatusCode::BAD_REQUEST, "Invalid run UUID", headers))?;
    Ok(Scope {
        org: auth.org_id,
        project,
        run,
        execution: None,
    })
}

async fn enqueue(pool: &PgPool, scope: &Scope, execution: i32) -> Result<bool, sqlx::Error> {
    authorize(pool, scope).await?;
    owner::cancel_execution(pool, &scope.project, scope.run, execution).await
}

pub(in super::super) async fn cancel(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    let scope = match cancel_scope(&request, project, &run) {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let body = match tokio::time::timeout(READ_TIMEOUT, to_bytes(body, 1024)).await {
        Ok(Ok(body)) => body,
        _ => {
            return failure(
                StatusCode::BAD_REQUEST,
                "Invalid cancellation body",
                headers,
            );
        }
    };
    let cancellation = match serde_json::from_slice::<Cancellation>(&body) {
        Ok(body) if body.execution >= 0 => body,
        _ => {
            return failure(
                StatusCode::BAD_REQUEST,
                "Invalid cancellation body",
                headers,
            );
        }
    };
    let response = match tokio::time::timeout(
        READ_TIMEOUT,
        enqueue(&storage.pool, &scope, cancellation.execution),
    )
    .await
    {
        Ok(Ok(true)) => native_json(StatusCode::ACCEPTED, json!({"queued": true}), headers),
        Ok(Ok(false)) => failure(
            StatusCode::CONFLICT,
            "Execution cannot be cancelled",
            headers,
        ),
        Ok(Err(error)) => read_error(error, headers),
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Flow cancellation timed out",
            headers,
        ),
    };
    private(response)
}
