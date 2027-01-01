use super::common::{SOURCE_SLOTS, source_body, source_scope};
use super::*;
use axum::body::Body;
use serde::Deserialize;
use tokio::sync::SemaphorePermit;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    source: String,
}

async fn render(
    body: Body,
    permit: SemaphorePermit<'static>,
) -> Result<Result<String, owner::SourceDiagnostic>, StatusCode> {
    let preview: Preview = source_body(body).await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        owner::preview_with_diagnostics(&preview.source)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn authorized_preview(
    pool: &PgPool,
    org: &str,
    project: &str,
    body: Body,
    headers: &HeaderMap,
) -> Response {
    if let Err(error) = authorize_project(pool, org, project).await {
        return read_error(error, headers);
    }
    let permit = match SOURCE_SLOTS.try_acquire() {
        Ok(permit) => permit,
        Err(_) => {
            return failure(
                StatusCode::SERVICE_UNAVAILABLE,
                "Preview unavailable",
                headers,
            );
        }
    };
    match render(body, permit).await {
        Ok(Ok(html)) => native_json(StatusCode::OK, json!({"html": html}), headers),
        Ok(Err(error)) => failure(
            StatusCode::UNPROCESSABLE_ENTITY,
            &error.browser_message(),
            headers,
        ),
        Err(status) => failure(status, "Could not preview workflow", headers),
    }
}

pub(in super::super) async fn preview(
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
        authorized_preview(&storage.pool, &org, &project, body, headers),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => failure(
            StatusCode::SERVICE_UNAVAILABLE,
            "Preview timed out",
            headers,
        ),
    };
    private(response)
}
