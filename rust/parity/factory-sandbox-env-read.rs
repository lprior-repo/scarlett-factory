use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

#[derive(sqlx::FromRow)]
pub(super) struct SandboxEnv {
    name: String,
    pub(super) applies_to: String,
    updated_by: Option<String>,
    updated_at: DateTime<Utc>,
}

pub(super) enum Read {
    NotFound,
    Native(Value),
}

const PROJECT_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_projects \
    WHERE org_id = $1 AND id = $2::uuid)";

const SANDBOX_ENVS_SQL: &str = "SELECT name, applies_to, updated_by, updated_at \
    FROM factory_sandbox_envs WHERE org_id = $1 AND project_id = $2 ORDER BY name ASC";

pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
    writable: bool,
) -> Result<Read, sqlx::Error> {
    if !project_exists(pool, org_id, id).await? {
        return Ok(Read::NotFound);
    }
    let rows = sqlx::query_as::<_, SandboxEnv>(SANDBOX_ENVS_SQL)
        .bind(org_id)
        .bind(id)
        .fetch_all(pool)
        .await?;
    let envs: Vec<Value> = rows.into_iter().map(env_dto).collect();
    Ok(Read::Native(json!({ "envs": envs, "writable": writable })))
}

pub(super) async fn project_exists(
    pool: &PgPool,
    org_id: &str,
    id: &str,
) -> Result<bool, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(false);
    }
    sqlx::query_scalar(PROJECT_EXISTS_SQL)
        .bind(org_id)
        .bind(id)
        .fetch_one(pool)
        .await
}

pub(super) fn env_dto(env: SandboxEnv) -> Value {
    json!({
        "name": env.name,
        "appliesTo": env.applies_to,
        "updatedAt": iso_millis(env.updated_at),
        "updatedBy": env.updated_by
    })
}

fn iso_millis(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}
