use std::future::Future;

use axum::{extract::Request, http::StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::factory_request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};

pub(super) const PROJECT_HEADER: &str = "x-scarlett-project";
const MIGRATION: &str = include_str!("../../../../migrations/0410-observability-project-scope.sql");
const PROJECT_LOOKUP: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ObservabilityScope {
    organization_id: String,
    user_id: String,
    project: ProjectFilter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectFilter {
    Project(Uuid),
    #[cfg(test)]
    Unscoped,
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct RequireProjectForTest;

enum Claim {
    Denied((StatusCode, Value)),
    Project(RequestAuth, Uuid),
    #[cfg(test)]
    Unscoped,
}

impl ObservabilityScope {
    pub(super) fn organization_id(&self) -> &str {
        &self.organization_id
    }

    pub(super) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(super) fn project_id(&self) -> Option<Uuid> {
        match self.project {
            ProjectFilter::Project(id) => Some(id),
            #[cfg(test)]
            ProjectFilter::Unscoped => None,
        }
    }

    pub(super) fn event_predicate(&self, prefix: &str) -> String {
        match self.project {
            ProjectFilter::Project(id) => format!("{prefix}project_id='{id}'::uuid"),
            #[cfg(test)]
            ProjectFilter::Unscoped => format!(
                "COALESCE({prefix}payload->>'organizationId','local')='local' AND COALESCE({prefix}payload->>'userId','local')='local'"
            ),
        }
    }

    pub(super) fn span_predicate(&self, prefix: &str) -> String {
        match self.project {
            ProjectFilter::Project(id) => format!("{prefix}project_id='{id}'::uuid"),
            #[cfg(test)]
            ProjectFilter::Unscoped => format!(
                "COALESCE({prefix}\"organizationId\",'local')='local' AND COALESCE({prefix}\"userId\",'local')='local'"
            ),
        }
    }

    #[cfg(test)]
    pub(super) fn unscoped_for_test() -> Self {
        Self {
            organization_id: "local".to_owned(),
            user_id: "local".to_owned(),
            project: ProjectFilter::Unscoped,
        }
    }
}

pub(super) fn resolve<'a>(
    pool: &'a PgPool,
    request: &Request,
) -> impl Future<Output = Result<ObservabilityScope, (StatusCode, Value)>> + Send + use<'a> {
    let claim = claim(request);
    async move {
        let (auth, project) = match claim {
            Claim::Denied(response) => return Err(response),
            #[cfg(test)]
            Claim::Unscoped => return Ok(ObservabilityScope::unscoped_for_test()),
            Claim::Project(auth, project) => (auth, project),
        };
        let found: bool = sqlx::query_scalar(PROJECT_LOOKUP)
            .bind(&auth.org_id)
            .bind(project)
            .fetch_one(pool)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "Observability project lookup failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Project lookup failed"}),
                )
            })?;
        if !found {
            return Err(project_not_found());
        }
        Ok(ObservabilityScope {
            organization_id: auth.org_id,
            user_id: auth.user_id,
            project: ProjectFilter::Project(project),
        })
    }
}

fn claim(request: &Request) -> Claim {
    let mut headers = request.headers().get_all(PROJECT_HEADER).iter();
    let header = headers.next();
    #[cfg(test)]
    if header.is_none()
        && request
            .extensions()
            .get::<RequireProjectForTest>()
            .is_none()
    {
        return Claim::Unscoped;
    }
    let auth = match resolve_request_auth(request) {
        Ok(auth) => auth,
        Err(RequestAuthError::AuthRequired | RequestAuthError::OrgRequired) => {
            return Claim::Denied((StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"})));
        }
    };
    let Some(header) = header.filter(|value| !value.is_empty()) else {
        return Claim::Denied(project_required());
    };
    if headers.next().is_some() {
        return Claim::Denied(project_required());
    }
    match header
        .to_str()
        .ok()
        .and_then(|raw| Uuid::parse_str(raw).ok())
    {
        Some(project) => Claim::Project(auth, project),
        None => Claim::Denied(project_not_found()),
    }
}

pub(crate) async fn migrate<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
) -> Result<(), sqlx::Error> {
    executor.execute(sqlx::raw_sql(MIGRATION)).await.map(drop)
}

fn project_required() -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
    )
}

fn project_not_found() -> (StatusCode, Value) {
    (
        StatusCode::NOT_FOUND,
        json!({"error":"Project not found.","code":"project_not_found"}),
    )
}
