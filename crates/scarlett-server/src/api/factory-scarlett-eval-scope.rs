use axum::{extract::Request, http::StatusCode, response::Response};
use serde_json::json;
use sqlx::PgPool;

use super::factory_request_auth::resolve_request_auth;
use super::native_json;

pub(super) const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EvalScope {
    pub user_id: String,
    pub org_id: String,
    pub project_id: String,
}

impl EvalScope {
    pub(super) async fn resolve(pool: &PgPool, request: &Request) -> Result<Self, Response> {
        let headers = request.headers();
        let auth = resolve_request_auth(request).map_err(|_| {
            native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            )
        })?;
        let mut projects = headers.get_all(PROJECT_HEADER).iter();
        let project_id = match (projects.next(), projects.next()) {
            (Some(project), None) => project.to_str().ok().filter(|id| !id.is_empty()),
            _ => None,
        }
        .ok_or_else(|| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
                headers,
            )
        })?;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM public.factory_projects WHERE org_id=$1 AND id::text=$2)",
        )
        .bind(&auth.org_id)
        .bind(project_id)
        .fetch_one(pool)
        .await;
        match exists {
            Ok(true) => Ok(Self {
                user_id: auth.user_id,
                org_id: auth.org_id,
                project_id: project_id.to_owned(),
            }),
            Ok(false) => Err(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Project not found.","code":"project_not_found"}),
                headers,
            )),
            Err(error) => {
                tracing::error!(%error, "Could not resolve the evaluation project");
                Err(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error resolving project"}),
                    headers,
                ))
            }
        }
    }

    pub(super) fn admits(&self, organization: Option<&str>, project: Option<&str>) -> bool {
        organization.is_none_or(|id| id == self.org_id)
            && project.is_none_or(|id| id == self.project_id)
    }
}
