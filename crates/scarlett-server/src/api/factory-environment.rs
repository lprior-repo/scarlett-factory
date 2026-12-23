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
    repository_id: String,
    slug: Option<String>,
    default_branch: Option<String>,
    position: Option<i32>,
    in_environment: Option<bool>,
    setup_command: Option<String>,
    teardown_command: Option<String>,
    last_build_status: Option<String>,
    last_build_error: Option<String>,
}

pub(super) enum Read {
    NotFound,
    Native(Value),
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

const REPOSITORIES_SQL: &str = "SELECT pr.id::text, pr.connection_id, pr.repository_id, \
    r.slug, r.default_branch, pr.position, pr.in_environment, pr.setup_command, pr.teardown_command, \
    pr.last_build_status, pr.last_build_error \
    FROM factory_project_source_control_connections c \
    JOIN factory_projects p ON p.id::text = c.factory_project_id AND p.org_id = $1 \
    JOIN factory_project_repositories pr ON pr.connection_id = c.id::text \
    LEFT JOIN source_control_repositories r ON r.id::text = pr.repository_id AND EXISTS ( \
      SELECT 1 FROM source_control_installations i WHERE i.id::text = r.installation_id \
        AND i.org_id = $1 AND i.integration_id = c.integration_id) \
    WHERE c.factory_project_id = $2 AND c.integration_id = ANY($3::text[]) \
    ORDER BY COALESCE(pr.position, 0), date_trunc('milliseconds', pr.created_at), \
      array_position($3::text[], c.integration_id), pr.position, pr.created_at, pr.id";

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
    Ok(Read::Native(
        project_payload(pool, org_id, environment, integrations).await?,
    ))
}

async fn project_payload<'db>(
    db: impl PgExecutor<'db>,
    org_id: &str,
    environment: Environment,
    integrations: &[&str],
) -> Result<Value, sqlx::Error> {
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
    let repositories: Vec<_> = repositories.into_iter().map(repository_dto).collect();
    Ok(json!({ "environment": {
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
    }}))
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
    MalformedSettings,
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
            Err(Settings::MalformedStored) => return Ok(Write::MalformedSettings),
        }
    } else {
        false
    };
    let repositories_changed = if let Some(repositories) = patch.repositories.as_ref() {
        match factory_environment_patch_repositories::apply(
            &mut tx,
            org_id,
            &current.id,
            integrations,
            repositories,
        )
        .await?
        {
            RepositoryOutcome::Updated(changed) => changed,
            RepositoryOutcome::NotFound => return Ok(Write::RepositoryNotFound),
            RepositoryOutcome::IncompleteReorder => return Ok(Write::IncompleteReorder),
        }
    } else {
        false
    };

    let directory_changed = patch
        .sandbox_working_directory
        .as_ref()
        .is_some_and(|directory| directory != &current.sandbox_working_directory);
    let command_changed = patch
        .workspace_setup_command
        .as_ref()
        .is_some_and(|command| command != &current.workspace_setup_command);
    let settings_changed = settings
        && current
            .sandbox_settings
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|settings| !settings.is_empty());

    let updated =
        if directory_changed || command_changed || settings_changed || repositories_changed {
            let mut query = QueryBuilder::new(
                "UPDATE factory_projects SET updated_at = GREATEST( \
               date_trunc('milliseconds', clock_timestamp()), \
               date_trunc('milliseconds', updated_at) + interval '1 millisecond')",
            );
            if directory_changed {
                query
                    .push(", sandbox_working_directory = ")
                    .push_bind(patch.sandbox_working_directory.flatten());
            }
            if command_changed {
                query
                    .push(", workspace_setup_command = ")
                    .push_bind(patch.workspace_setup_command.flatten());
            }
            if settings_changed {
                query.push(", sandbox_settings = NULL");
            }
            query.push(" WHERE org_id = ").push_bind(org_id);
            query
                .push(" AND id = ")
                .push_bind(id)
                .push("::uuid RETURNING ")
                .push(environment_columns!());
            query
                .build_query_as::<Environment>()
                .fetch_one(&mut *tx)
                .await?
        } else {
            current
        };
    let body = project_payload(&mut *tx, org_id, updated, integrations).await?;
    tx.commit().await?;
    Ok(Write::Native(body))
}

enum Settings {
    Invalid(usize),
    MalformedStored,
}

fn merge_local_settings(
    stored: Option<&Value>,
    patch: &Map<String, Value>,
) -> Result<(), Settings> {
    let stored = match stored {
        None | Some(Value::Null) => None,
        Some(Value::Object(stored)) => Some(stored),
        Some(_) => return Err(Settings::MalformedStored),
    };
    let supplied = patch.values().filter(|value| !value.is_null()).count();
    if supplied == 0 {
        return Ok(());
    }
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
