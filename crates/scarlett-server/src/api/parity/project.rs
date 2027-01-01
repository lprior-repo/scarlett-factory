use axum::http::{HeaderMap, HeaderName};
use sqlx::PgPool;
use uuid::Uuid;

use super::error::ApiError;
use super::principal::ApiPrincipal;

pub(crate) const HEADER: HeaderName = HeaderName::from_static("x-scarlett-project");

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectScope {
    org: String,
    project: Uuid,
}

impl ProjectScope {
    pub(crate) fn org(&self) -> &str {
        &self.org
    }

    pub(crate) fn project(&self) -> Uuid {
        self.project
    }

    pub(crate) fn project_text(&self) -> String {
        self.project.to_string()
    }

    pub(crate) async fn resolve(
        principal: &ApiPrincipal,
        headers: &HeaderMap,
        pool: &PgPool,
    ) -> Result<Self, ApiError> {
        let chosen = choose(principal, headers)?;
        let Some(project) = Uuid::parse_str(&chosen).ok() else {
            return Err(unknown());
        };
        let found = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2)",
        )
        .bind(principal.org())
        .bind(project)
        .fetch_one(pool)
        .await
        .map_err(|error| {
            tracing::error!("Project lookup error: {error}");
            ApiError::internal("project lookup failed")
        })?;
        if found {
            Ok(Self {
                org: principal.org().to_owned(),
                project,
            })
        } else {
            Err(unknown())
        }
    }
}

fn unknown() -> ApiError {
    ApiError::not_found("Project not found")
}

pub(crate) fn choose(principal: &ApiPrincipal, headers: &HeaderMap) -> Result<String, ApiError> {
    let mut supplied = headers.get_all(HEADER).iter();
    if let Some(value) = supplied.next() {
        if supplied.next().is_some() {
            return Err(ApiError::bad_request(
                "X-Scarlett-Project must be sent at most once",
            ));
        }
        let text = value.to_str().map_err(|_| unknown())?.trim();
        return if principal.projects().names(text) {
            Ok(text.to_owned())
        } else {
            Err(unknown())
        };
    }
    if let super::principal::Projects::Only(list) = principal.projects()
        && let [only] = list.as_slice()
    {
        return Ok(only.clone());
    }
    principal
        .default_project()
        .map(str::to_owned)
        .ok_or(ApiError::ProjectRequired)
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
