//! Read-only projection of Factory's sandbox environment variable names.
//!
//! Mirrors `SandboxEnvRoutes` (routes/sandbox-envs.js) for
//! GET `/web/factory/projects/:id/sandbox-envs`, `SandboxEnvHandlers.list`
//! (environment/handlers.js), and `SandboxEnvsStorage.list`
//! (storage/domains/sandbox-envs/base.js). Only public metadata columns are selected:
//! the encrypted `value` column is never queried or serialized.
//!
//! The caller sets `Cache-Control: no-store` on every response from this route, including
//! the 404, and passes `writable` as `!secretsUnencrypted` from the factory wiring.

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
    /// Malformed id, or no project with this id in the organization. Same body for both,
    /// so cross-organization probes learn nothing new.
    NotFound,
    Native(Value),
}

// The project must belong to the caller's organization. The id is bound as received:
// the env rows are keyed by the raw path parameter, exactly as SandboxEnvRoutes passes it on.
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

/// `Date.prototype.toISOString()`: UTC with exactly three fractional digits.
fn iso_millis(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}
