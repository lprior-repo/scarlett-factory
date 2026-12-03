//! Read-only projection of Scarlett's LocalFactorySandbox environment.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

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

const ENVIRONMENT_SQL: &str = "SELECT id::text, sandbox_settings, sandbox_working_directory, \
    workspace_setup_command, active_template_id, active_template_heads FROM factory_projects \
    WHERE id = $2::uuid AND org_id = $1";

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
    let Some(environment) = sqlx::query_as::<_, Environment>(ENVIRONMENT_SQL)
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
    let repositories = if integrations.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as::<_, Repository>(REPOSITORIES_SQL)
            .bind(org_id)
            .bind(&environment.id)
            .bind(integrations)
            .fetch_all(pool)
            .await?
    };
    // The per-integration query in Factory does not define a tie-break for these rows.
    if repositories.windows(2).any(|pair| {
        let [left, right] = pair else { return false };
        left.integration_id == right.integration_id
            && left.position == right.position
            && left.created_at == right.created_at
    }) {
        return Ok(Read::UseOriginal);
    }
    let repositories: Vec<_> = repositories.into_iter().map(repository_dto).collect();
    Ok(Read::Native(json!({ "environment": {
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
        "settings": {},
        "sandboxWorkingDirectory": environment.sandbox_working_directory,
        "workspaceSetupCommand": environment.workspace_setup_command,
        "activeTemplateId": environment.active_template_id,
        "activeTemplateHeads": environment.active_template_heads,
        "repositories": repositories
    }})))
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
