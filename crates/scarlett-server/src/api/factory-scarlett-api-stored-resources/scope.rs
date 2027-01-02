use axum::{extract::Request, http::HeaderMap};
use sqlx::PgPool;
use uuid::Uuid;

use super::super::factory_request_auth::resolve_request_auth;
use super::super::factory_scarlett_api_responses::compose;
use super::problem::Problem;

const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug)]
pub(super) struct Scope {
    pub(super) organization: String,
    pub(super) project: String,
    pub(super) conversation: String,
}

impl Scope {
    pub(super) fn requested(request: &Request) -> Result<Self, Problem> {
        let organization = resolve_request_auth(request)
            .map_err(|_| Problem::Unauthorized)?
            .org_id;
        let header = request
            .headers()
            .get(PROJECT_HEADER)
            .filter(|value| !value.is_empty())
            .ok_or(Problem::ProjectRequired)?;
        let project = header
            .to_str()
            .ok()
            .and_then(|value| Uuid::parse_str(value).ok())
            .ok_or(Problem::ProjectNotFound)?
            .to_string();
        Ok(Self {
            organization,
            project,
            conversation: compose::scope(request.extensions()).to_owned(),
        })
    }

    pub(super) async fn verify(self, pool: &PgPool) -> Result<Self, Problem> {
        let known = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id=$1 AND id=$2::uuid)",
        )
        .bind(&self.organization)
        .bind(&self.project)
        .fetch_one(pool)
        .await?;
        if known {
            Ok(self)
        } else {
            Err(Problem::ProjectNotFound)
        }
    }
}

pub(in super::super) fn requested_project(headers: &HeaderMap) -> Option<String> {
    headers
        .get(PROJECT_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .map(|project| project.to_string())
}
