use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;
use sqlx::PgPool;
use std::future::Future;

use super::factory_request_auth::{RequestAuth, resolve_request_auth};
use super::native_json;

pub(super) const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct EvalScope {
    pub user_id: String,
    pub org_id: String,
    pub project_id: String,
}

impl EvalScope {
    pub(super) fn resolve<'a>(
        pool: &'a PgPool,
        request: &Request,
    ) -> impl Future<Output = Result<Self, Response>> + Send + 'a {
        let headers = request.headers().clone();
        let auth = resolve_request_auth(request).map_err(|_| {
            native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &headers,
            )
        });
        async move {
            let auth = auth?;
            Self::resolve_owned(pool, auth, headers).await
        }
    }

    pub(super) async fn resolve_owned(
        pool: &PgPool,
        auth: RequestAuth,
        headers: HeaderMap,
    ) -> Result<Self, Response> {
        let mut projects = headers.get_all(PROJECT_HEADER).iter();
        let project_id = match (projects.next(), projects.next()) {
            (Some(project), None) => project
                .to_str()
                .ok()
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            _ => None,
        }
        .ok_or_else(|| {
            native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
                &headers,
            )
        })?;
        let user_id = auth.user_id;
        let org_id = auth.org_id;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM public.factory_projects WHERE org_id=$1 AND id::text=$2 AND created_by=$3)",
        )
        .bind(&org_id)
        .bind(&project_id)
        .bind(&user_id)
        .fetch_one(pool)
        .await;
        match exists {
            Ok(true) => Ok(Self {
                user_id,
                org_id,
                project_id,
            }),
            Ok(false) => Err(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Project not found.","code":"project_not_found"}),
                &headers,
            )),
            Err(error) => {
                tracing::error!(%error, "Could not resolve the evaluation project");
                Err(native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error resolving project"}),
                    &headers,
                ))
            }
        }
    }

    pub(super) fn admits(&self, organization: Option<&str>, project: Option<&str>) -> bool {
        organization.is_none_or(|id| id == self.org_id)
            && project.is_none_or(|id| id == self.project_id)
    }
}
