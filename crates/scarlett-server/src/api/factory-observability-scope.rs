use axum::{extract::Request, http::StatusCode};
use serde_json::{Value, json};
use uuid::Uuid;

use super::parity::{ApiError, ProjectScope, authorize_request};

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

    pub(super) fn change_predicate(&self, prefix: &str) -> String {
        format!(
            "{prefix}organization_id={} AND {prefix}project_id='{}'::uuid",
            sql_string(&self.organization_id),
            self.project_id
        )
    }

    pub(super) fn span_change_join(&self, change: &str, base: &str) -> String {
        format!(
            "{change}.organization_id = COALESCE({base}\"organizationId\",'local') AND {change}.project_id = {base}.project_id"
        )
    }

    pub(super) fn event_change_join(&self, change: &str, base: &str) -> String {
        format!(
            "{change}.organization_id = COALESCE({base}.payload->>'organizationId','local') AND {change}.project_id = {base}.project_id"
        )
    }
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub(super) async fn resolve(
    pool: &sqlx::PgPool,
    request: &Request,
) -> Result<ObservabilityScope, (StatusCode, Value)> {
    let (principal, project) = authorize_request(pool, request)
        .await
        .map_err(error_response)?;
    Ok(ObservabilityScope::new(&project, principal.user_id()))
}

fn error_response(error: ApiError) -> (StatusCode, Value) {
    let status = error.status();
    match error {
        ApiError::Http(error) => {
            let mut body = json!({"error": error.detail});
            if let Some(code) = error.code {
                body["code"] = json!(code);
            }
            if let Some(meta) = error.meta {
                body["meta"] = Value::Object(meta);
            }
            (status, body)
        }
        ApiError::Validation { context, issues } => (
            status,
            json!({"error": format!("{context:?}"), "issues": issues.len()}),
        ),
    }
}

pub(crate) async fn migrate<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
) -> Result<(), sqlx::Error> {
    executor.execute(sqlx::raw_sql(MIGRATION)).await.map(drop)
}

