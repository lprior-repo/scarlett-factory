use std::collections::BTreeMap;

use serde_json::Value;
use sqlx::{PgPool, Row};
use thiserror::Error;
use uuid::Uuid;

use super::Scope;

const RESOLVE_SQL: &str = "
SELECT
    r.context->'manifest_settings' AS manifest,
    r.context->'args'->'dry_run' = 'true'::jsonb AS dry_run,
    (
        SELECT to_jsonb(e)
        FROM public.scarlett_environment_revisions e
        WHERE e.org_id = r.org
            AND e.project_id = r.project_id
            AND e.id = r.context->'manifest_settings'->'environment'->>'id'
            AND e.revision = r.context->'manifest_settings'->'environment'->>'revision'
    ) AS environment,
    (
        SELECT COALESCE(
            jsonb_agg(to_jsonb(m) ORDER BY refs.ordinality)
                FILTER (WHERE m.id IS NOT NULL),
            '[]'::jsonb
        )
        FROM jsonb_array_elements(
            CASE
                WHEN jsonb_typeof(r.context->'manifest_settings'->'mcp_servers') = 'array'
                THEN r.context->'manifest_settings'->'mcp_servers'
                ELSE '[]'::jsonb
            END
        ) WITH ORDINALITY AS refs(value, ordinality)
        LEFT JOIN public.scarlett_mcp_server_revisions m
            ON m.org_id = r.org
            AND m.project_id = r.project_id
            AND m.id = refs.value->>'id'
            AND m.revision = refs.value->>'revision'
    ) AS mcp_servers
FROM public.scarlett_api_runs r
WHERE r.run_id = $1
    AND ($2::text IS NULL OR r.org = $2)
    AND ($3::text IS NULL OR r.project_id = $3)
";

#[derive(Debug, Clone, PartialEq)]
pub struct RunSettings {
    pub dry_run: bool,
    pub referenced: bool,
    pub environment: Value,
    pub mcp_servers: Vec<Value>,
}

impl RunSettings {
    pub fn allow_local(&self) -> Result<bool, RunSettingsError> {
        if !self.referenced {
            return Ok(false);
        }
        match self.environment.get("allow_local") {
            None => Ok(false),
            Some(Value::Bool(allowed)) => Ok(*allowed),
            Some(_) => Err(RunSettingsError::Malformed),
        }
    }

    pub fn environment_variables(&self) -> Result<BTreeMap<String, String>, RunSettingsError> {
        if !self.referenced {
            return Ok(BTreeMap::new());
        }
        let env = self
            .environment
            .get("env_json")
            .ok_or(RunSettingsError::Malformed)?;
        serde_json::from_value(env.clone()).map_err(|_| RunSettingsError::Malformed)
    }
}

#[derive(Debug, Error)]
pub enum RunSettingsError {
    #[error("run configuration lookup failed: {0}")]
    Database(#[from] sqlx::Error),
    #[error("run was not found in the requested organization and project")]
    NotFound,
    #[error("run configuration reference is malformed; expected Scarlett YAML manifest settings")]
    Malformed,
    #[error("dry run requires an authorized local environment")]
    DryRunNotAllowed,
    #[error("run environment revision {revision} of `{id}` is no longer available")]
    MissingEnvironment { id: String, revision: String },
    #[error("run MCP server revision {revision} of `{id}` is no longer available")]
    MissingMcpServer { id: String, revision: String },
}

struct Reference {
    id: String,
    revision: String,
}

fn reference(value: &Value) -> Result<Reference, RunSettingsError> {
    let object = value.as_object().ok_or(RunSettingsError::Malformed)?;
    if object.len() != 2 {
        return Err(RunSettingsError::Malformed);
    }
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or(RunSettingsError::Malformed)?;
    let revision = value
        .get("revision")
        .and_then(Value::as_str)
        .filter(|revision| !revision.is_empty())
        .ok_or(RunSettingsError::Malformed)?;
    Ok(Reference {
        id: id.to_owned(),
        revision: revision.to_owned(),
    })
}

fn matches(row: &Value, reference: &Reference) -> Result<bool, RunSettingsError> {
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .ok_or(RunSettingsError::Malformed)?;
    let revision = row
        .get("revision")
        .and_then(Value::as_str)
        .ok_or(RunSettingsError::Malformed)?;
    Ok(id == reference.id && revision == reference.revision)
}

pub async fn resolve(pool: &PgPool, run_id: Uuid) -> Result<RunSettings, RunSettingsError> {
    resolve_inner(pool, run_id, None).await
}

pub async fn resolve_scoped(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
) -> Result<RunSettings, RunSettingsError> {
    resolve_inner(pool, run_id, Some(scope)).await
}

async fn resolve_inner(
    pool: &PgPool,
    run_id: Uuid,
    scope: Option<&Scope>,
) -> Result<RunSettings, RunSettingsError> {
    let row = sqlx::query(RESOLVE_SQL)
        .bind(run_id)
        .bind(scope.map(Scope::org))
        .bind(scope.map(Scope::project))
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        if scope.is_some() {
            return Err(RunSettingsError::NotFound);
        }
        return Ok(RunSettings {
            dry_run: false,
            referenced: false,
            environment: Value::Null,
            mcp_servers: Vec::new(),
        });
    };
    let dry_run = row.try_get::<Option<bool>, _>("dry_run")? == Some(true);
    let manifest: Option<Value> = row.try_get("manifest")?;
    if dry_run && manifest.as_ref().is_none_or(Value::is_null) {
        return Err(RunSettingsError::DryRunNotAllowed);
    }
    let Some(manifest) = manifest else {
        return Ok(RunSettings {
            dry_run: false,
            referenced: false,
            environment: Value::Null,
            mcp_servers: Vec::new(),
        });
    };
    if manifest.is_null() {
        return Ok(RunSettings {
            dry_run: false,
            referenced: false,
            environment: Value::Null,
            mcp_servers: Vec::new(),
        });
    }
    let environment_ref = reference(
        manifest
            .get("environment")
            .ok_or(RunSettingsError::Malformed)?,
    )?;
    let mcp_refs = manifest
        .get("mcp_servers")
        .and_then(Value::as_array)
        .ok_or(RunSettingsError::Malformed)?
        .iter()
        .map(reference)
        .collect::<Result<Vec<_>, _>>()?;
    let environment: Option<Value> = row.try_get("environment")?;
    let environment = match environment {
        Some(environment) if !environment.is_null() => environment,
        _ => {
            return Err(RunSettingsError::MissingEnvironment {
                id: environment_ref.id,
                revision: environment_ref.revision,
            });
        }
    };
    if !matches(&environment, &environment_ref)? {
        return Err(RunSettingsError::MissingEnvironment {
            id: environment_ref.id,
            revision: environment_ref.revision,
        });
    }
    let mcp_servers: Value = row.try_get("mcp_servers")?;
    let mcp_servers = mcp_servers
        .as_array()
        .ok_or(RunSettingsError::Malformed)?
        .clone();
    for reference in &mcp_refs {
        let mut found = false;
        for row in &mcp_servers {
            if matches(row, reference)? {
                found = true;
                break;
            }
        }
        if !found {
            return Err(RunSettingsError::MissingMcpServer {
                id: reference.id.clone(),
                revision: reference.revision.clone(),
            });
        }
    }
    if dry_run && (environment.get("provider").and_then(Value::as_str) != Some("local")
        || environment.get("allow_local").and_then(Value::as_bool) != Some(true)) {
        return Err(RunSettingsError::DryRunNotAllowed);
    }
    Ok(RunSettings {
        dry_run,
        referenced: true,
        environment,
        mcp_servers,
    })
}
