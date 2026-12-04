//! Project environment storage and projection for Scarlett's local sandbox.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgExecutor, PgPool, QueryBuilder};

use super::factory_environment_patch_input::Patch;
use super::factory_environment_patch_repositories::{self, Outcome as RepositoryOutcome};
use super::factory_projects::is_uuid;

#[derive(sqlx::FromRow)]
struct Environment {
    id: String,
    sandbox_settings: Option<Value>,
    sandbox_working_directory: Option<String>,
    workspace_setup_command: Option<String>,
    active_template_id: Option<String>,
    active_template_heads: Option<Value>,
}

#[derive(sqlx::FromRow)]
struct Repository {
    id: String,
    connection_id: String,
    integration_id: String,
    repository_id: String,
    slug: Option<String>,
    default_branch: Option<String>,
    position: Option<i32>,
    in_environment: Option<bool>,
    setup_command: Option<String>,
    teardown_command: Option<String>,
    last_build_status: Option<String>,
    last_build_error: Option<String>,
    created_at: DateTime<Utc>,
}

pub(super) enum Read {
    NotFound,
    Native(Value),
    UseOriginal,
}

macro_rules! environment_columns {
    () => {
        "id::text, sandbox_settings, sandbox_working_directory, \
         workspace_setup_command, active_template_id, active_template_heads"
    };
}

macro_rules! select_environment {
    ($suffix:literal) => {
        concat!(
            "SELECT ",
            environment_columns!(),
            " FROM factory_projects WHERE org_id = $1 AND id = $2::uuid",
            $suffix
        )
    };
}

// Environment links are scoped by the authorized project and configured integration,
// not by the connection's installation; the linked repository's own installation
// must belong to the same tenant and integration for its metadata to be visible.
const REPOSITORIES_SQL: &str = "SELECT pr.id::text, pr.connection_id, c.integration_id, pr.repository_id, \
    r.slug, r.default_branch, pr.position, pr.in_environment, pr.setup_command, pr.teardown_command, \
    pr.last_build_status, pr.last_build_error, pr.created_at \
    FROM factory_project_source_control_connections c \
    JOIN factory_projects p ON p.id::text = c.factory_project_id AND p.org_id = $1 \
    JOIN factory_project_repositories pr ON pr.connection_id = c.id::text \
    LEFT JOIN source_control_repositories r ON r.id::text = pr.repository_id AND EXISTS ( \
      SELECT 1 FROM source_control_installations i WHERE i.id::text = r.installation_id \
        AND i.org_id = $1 AND i.integration_id = c.integration_id) \
    WHERE c.factory_project_id = $2 AND c.integration_id = ANY($3::text[]) \
    ORDER BY COALESCE(pr.position, 0), date_trunc('milliseconds', pr.created_at), \
      array_position($3::text[], c.integration_id), pr.position, pr.created_at";

pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    id: &str,
    integrations: &[&str],
) -> Result<Read, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(Read::NotFound);
    }
    let Some(environment) = sqlx::query_as::<_, Environment>(select_environment!(""))
        .bind(org_id)
        .bind(id)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(Read::NotFound);
    };
    match &environment.sandbox_settings {
        None | Some(Value::Null) => {}
        Some(Value::Object(settings)) if settings.is_empty() => {}
        // The original GET removes settings rejected by the provider schema and saves the
        // cleanup. Don't hide that side effect by returning a projected empty document.
        Some(_) => return Ok(Read::UseOriginal),
    }
    Ok(
        match project_payload(pool, org_id, environment, integrations).await? {
            Some(body) => Read::Native(body),
            None => Read::UseOriginal,
        },
    )
}

async fn project_payload<'db>(
    db: impl PgExecutor<'db>,
    org_id: &str,
    environment: Environment,
    integrations: &[&str],
) -> Result<Option<Value>, sqlx::Error> {
    let repositories = if integrations.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as::<_, Repository>(REPOSITORIES_SQL)
            .bind(org_id)
            .bind(&environment.id)
            .bind(integrations)
            .fetch_all(db)
            .await?
    };
    // The per-integration query in Factory does not define a tie-break for these rows.
    if repositories.windows(2).any(|pair| {
        let [left, right] = pair else { return false };
        left.integration_id == right.integration_id
            && left.position == right.position
            && left.created_at == right.created_at
    }) {
        return Ok(None);
    }
    let repositories: Vec<_> = repositories.into_iter().map(repository_dto).collect();
    Ok(Some(json!({ "environment": {
        "sandbox": {
            "provider": "local",
            "settingsSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false,
                "$schema": "http://json-schema.org/draft-07/schema#"
            },
            "capabilities": {"template": false, "builds": {"available": false, "history": false}}
        },
        "settings": environment.sandbox_settings.filter(|settings| !settings.is_null()).unwrap_or_else(|| json!({})),
        "sandboxWorkingDirectory": environment.sandbox_working_directory,
        "workspaceSetupCommand": environment.workspace_setup_command,
        "activeTemplateId": environment.active_template_id,
        "activeTemplateHeads": environment.active_template_heads,
        "repositories": repositories
    }})))
}

pub(super) async fn exists(pool: &PgPool, org_id: &str, id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(org_id)
    .bind(id)
    .fetch_one(pool)
    .await
}

pub(super) enum Write {
    Native(Value),
    ProjectNotFound,
    RepositoryNotFound,
    IncompleteReorder,
    InvalidSettings(usize),
    UseOriginal,
}

pub(super) async fn update(
    pool: &PgPool,
    org_id: &str,
    id: &str,
    integrations: &[&str],
    patch: Patch,
) -> Result<Write, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let Some(current) = sqlx::query_as::<_, Environment>(select_environment!(" FOR UPDATE"))
        .bind(org_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Write::ProjectNotFound);
    };
    let settings = if let Some(settings) = patch.settings.as_ref() {
        match merge_local_settings(current.sandbox_settings.as_ref(), settings) {
            Ok(()) => true,
            Err(Settings::Invalid(issues)) => return Ok(Write::InvalidSettings(issues)),
            Err(Settings::UseOriginal) => return Ok(Write::UseOriginal),
        }
    } else {
        // Local's additional-property diagnostics are at the document root.
        // The original payload's per-key cleanup leaves those stored keys alone
        // unless the request explicitly patches settings.
        false
    };
    if let Some(repositories) = patch.repositories.as_ref() {
        match factory_environment_patch_repositories::apply(
            &mut tx,
            org_id,
            &current.id,
            integrations,
            repositories,
        )
        .await?
        {
            RepositoryOutcome::Updated => {}
            RepositoryOutcome::NotFound => return Ok(Write::RepositoryNotFound),
            RepositoryOutcome::IncompleteReorder => return Ok(Write::IncompleteReorder),
        }
    }

    let mut query = QueryBuilder::new(
        "UPDATE factory_projects SET updated_at = date_trunc('milliseconds', clock_timestamp())",
    );
    if let Some(directory) = patch.sandbox_working_directory {
        query
            .push(", sandbox_working_directory = ")
            .push_bind(directory);
    }
    if let Some(command) = patch.workspace_setup_command {
        query
            .push(", workspace_setup_command = ")
            .push_bind(command);
    }
    if settings {
        query.push(", sandbox_settings = NULL");
    }
    query.push(" WHERE org_id = ").push_bind(org_id);
    query
        .push(" AND id = ")
        .push_bind(id)
        .push("::uuid RETURNING ")
        .push(environment_columns!());
    let updated = query
        .build_query_as::<Environment>()
        .fetch_one(&mut *tx)
        .await?;
    match project_payload(&mut *tx, org_id, updated, integrations).await? {
        Some(body) => {
            tx.commit().await?;
            Ok(Write::Native(body))
        }
        None => {
            tx.rollback().await?;
            Ok(Write::UseOriginal)
        }
    }
}

enum Settings {
    Invalid(usize),
    UseOriginal,
}

fn merge_local_settings(
    stored: Option<&Value>,
    patch: &Map<String, Value>,
) -> Result<(), Settings> {
    let stored = match stored {
        None | Some(Value::Null) => None,
        Some(Value::Object(stored)) => Some(stored),
        Some(_) => return Err(Settings::UseOriginal),
    };
    let supplied = patch.values().filter(|value| !value.is_null()).count();
    if supplied == 0 {
        return Ok(());
    }
    // AJV reports one root issue per extra property of the attempted merge.
    // The original reports this first set of issues if retrying without stale
    // keys still fails; only keys replaced or removed by the patch aren't extra.
    let untouched = stored.map_or(0, |stored| {
        stored
            .keys()
            .filter(|key| !patch.contains_key(*key))
            .count()
    });
    Err(Settings::Invalid(supplied + untouched))
}

fn repository_dto(repository: Repository) -> Value {
    let status = match repository.last_build_status.as_deref() {
        Some("configured") => "configured",
        Some("failed") => "failed",
        _ => "unbuilt",
    };
    json!({
        "projectRepositoryId": repository.id,
        "connectionId": repository.connection_id,
        "repositoryId": repository.repository_id,
        "slug": repository.slug,
        "defaultBranch": repository.default_branch,
        "position": repository.position.unwrap_or(0),
        "inEnvironment": repository.in_environment.unwrap_or(true),
        "setupCommand": repository.setup_command,
        "teardownCommand": repository.teardown_command,
        "lastBuildStatus": status,
        "lastBuildError": repository.last_build_error
    })
}
