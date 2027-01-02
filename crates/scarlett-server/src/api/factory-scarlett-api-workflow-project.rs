use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::super::native_json;

pub(in super::super::super) struct ResolvedProject {
    pub(in super::super::super) org_id: String,
    pub(in super::super::super) project_id: Uuid,
}

pub(in super::super::super) async fn resolve(
    pool: &PgPool,
    headers: &HeaderMap,
) -> Result<ResolvedProject, Response> {
    let Some(value) = headers
        .get("x-scarlett-project")
        .and_then(|value| value.to_str().ok())
    else {
        return Err(project_required(headers));
    };
    let project_id = Uuid::parse_str(value).map_err(|_| project_not_found(headers))?;
    let org_id =
        sqlx::query_scalar::<_, String>("SELECT org_id FROM factory_projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|_| project_lookup_failed(headers))?
            .ok_or_else(|| project_not_found(headers))?;
    Ok(ResolvedProject { org_id, project_id })
}

fn project_required(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
        headers,
    )
}

fn project_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found.","code":"project_not_found"}),
        headers,
    )
}

fn project_lookup_failed(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Project lookup failed"}),
        headers,
    )
}
