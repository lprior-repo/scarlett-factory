use axum::{extract::Request, http::StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use super::factory_request_auth::{RequestAuthError, resolve_request_auth};
use super::parity::project::ProjectScope;

pub(super) const PROJECT_HEADER: &str = "x-scarlett-project";
const MIGRATION: &str = concat!(
    include_str!("../../../../migrations/0410-observability-project-scope.sql"),
    include_str!("../../../../migrations/0460-observability-project-backfill.sql")
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ObservabilityScope {
    organization_id: String,
    user_id: String,
    project_id: Uuid,
}

impl ObservabilityScope {
    pub(super) fn new(project: &ProjectScope, user_id: impl Into<String>) -> Self {
        Self {
            organization_id: project.org_id().to_owned(),
            user_id: user_id.into(),
            project_id: project.project_id(),
        }
    }

    pub(super) fn organization_id(&self) -> &str {
        &self.organization_id
    }

    pub(super) fn user_id(&self) -> &str {
        &self.user_id
    }

    pub(super) fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub(super) fn event_predicate(&self, prefix: &str) -> String {
        format!(
            "COALESCE({prefix}payload->>'organizationId','local')={} AND {prefix}project_id='{}'::uuid",
            sql_string(&self.organization_id),
            self.project_id
        )
    }

    pub(super) fn span_predicate(&self, prefix: &str) -> String {
        format!(
            "COALESCE({prefix}\"organizationId\",'local')={} AND {prefix}project_id='{}'::uuid",
            sql_string(&self.organization_id),
            self.project_id
        )
    }
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(super) fn resolve(
    request: &Request,
) -> Result<ObservabilityScope, (StatusCode, Value)> {
    let auth = resolve_request_auth(request).map_err(|error| match error {
        RequestAuthError::AuthRequired => {
            (StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}))
        }
        RequestAuthError::OrgRequired => (
            StatusCode::FORBIDDEN,
            json!({"error":"organization_required"}),
        ),
    })?;
    let project = request
        .extensions()
        .get::<ProjectScope>()
        .ok_or_else(project_required)?;
    if project.org_id() != auth.org_id {
        return Err(project_not_found());
    }
    Ok(ObservabilityScope::new(project, auth.user_id))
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
