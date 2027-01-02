use axum::http::HeaderName;
use sqlx::PgPool;
use uuid::Uuid;

use super::error::ApiError;
use super::principal::ApiPrincipal;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    org_id: String,
    project_id: Uuid,
}

impl ProjectScope {
    pub const HEADER: HeaderName = HeaderName::from_static("x-scarlett-project");

    pub fn new(org_id: impl Into<String>, project_id: Uuid) -> Self {
        Self {
            org_id: org_id.into(),
            project_id,
        }
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub async fn resolve(
        pool: &PgPool,
        principal: &ApiPrincipal,
        requested: Option<&str>,
    ) -> Result<Self, ApiError> {
        let project_id = match requested {
            Some(value) => Some(parse_project(value)?),
            None => select_project(principal)?,
        };
        let Some(project_id) = project_id else {
            return Err(ApiError::with_code(
                axum::http::StatusCode::BAD_REQUEST,
                "Select a project with X-Scarlett-Project.",
                "project_required",
            ));
        };
        if !principal.allows_project(project_id) {
            return Err(project_not_found());
        }
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2)",
        )
        .bind(principal.org_id())
        .bind(project_id)
        .fetch_one(pool)
        .await
        .map_err(|_| ApiError::new(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "Project lookup failed"))?;
        if !exists {
            return Err(project_not_found());
        }
        Ok(Self::new(principal.org_id(), project_id))
    }
}

fn parse_project(value: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(value).map_err(|_| project_not_found())
}

fn select_project(principal: &ApiPrincipal) -> Result<Option<Uuid>, ApiError> {
    if let Some(project_id) = principal.default_project_id() {
        return Ok(Some(project_id));
    }
    match principal.projects() {
        [] => Ok(None),
        [project_id] => Ok(Some(*project_id)),
        _ => Err(ApiError::with_code(
            axum::http::StatusCode::BAD_REQUEST,
            "Select a project with X-Scarlett-Project.",
            "project_required",
        )),
    }
}

fn project_not_found() -> ApiError {
    ApiError::with_code(
        axum::http::StatusCode::NOT_FOUND,
        "Project not found.",
        "project_not_found",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::parity::principal::PrincipalKind;

    fn principal(projects: Vec<Uuid>) -> ApiPrincipal {
        ApiPrincipal::new(
            "org",
            "user",
            projects,
            None,
            PrincipalKind::Local,
        )
    }

    #[test]
    fn sole_project_is_the_default() {
        let project = Uuid::new_v4();
        assert_eq!(select_project(&principal(vec![project])).ok(), Some(Some(project)));
    }

    #[test]
    fn ambiguous_and_empty_projects_require_selection() {
        assert!(select_project(&principal(vec![])).ok() == Some(None));
        assert!(select_project(&principal(vec![Uuid::new_v4(), Uuid::new_v4()])).is_err());
    }

    #[test]
    fn explicit_scope_has_stable_accessors() {
        let project = Uuid::new_v4();
        let scope = ProjectScope::new("org", project);
        assert_eq!(scope.org_id(), "org");
        assert_eq!(scope.project_id(), project);
        assert_eq!(ProjectScope::HEADER.as_str(), "x-scarlett-project");
    }
}
