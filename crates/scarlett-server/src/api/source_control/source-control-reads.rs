use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use super::projects::is_uuid;

const CONNECTIONS_SQL: &str = "SELECT c.id::text AS id, c.factory_project_id, c.integration_id, \
       c.installation_id, c.created_by_user_id, c.created_at, \
       i.integration_id AS installation_integration_id, i.org_id AS installation_org_id, \
       i.connected_by_user_id, i.external_id AS installation_external_id, i.account_name, \
       i.account_type, i.provider_metadata AS installation_provider_metadata, \
       i.created_at AS installation_created_at, \
       pr.id::text AS project_repository_id, pr.repository_id, pr.branch, \
       pr.setup_command, pr.teardown_command, pr.position, pr.in_environment, \
       pr.last_build_status, pr.last_build_error, pr.created_at AS project_repository_created_at, \
       pr.updated_at AS project_repository_updated_at, r.id::text AS repository_row_id, \
       r.installation_id AS repository_installation_id, r.external_id AS repository_external_id, \
       r.slug, r.default_branch, r.provider_metadata AS repository_provider_metadata, \
       r.created_at AS repository_created_at, r.updated_at AS repository_updated_at \
FROM factory_project_source_control_connections c \
JOIN source_control_installations i ON i.id::text = c.installation_id \
 AND i.org_id = $1 AND i.integration_id = c.integration_id \
LEFT JOIN factory_project_repositories pr ON pr.connection_id = c.id::text \
LEFT JOIN source_control_repositories r ON r.id::text = pr.repository_id \
 AND EXISTS (SELECT 1 FROM source_control_installations ri \
             WHERE ri.id::text = r.installation_id AND ri.org_id = $1 \
               AND ri.integration_id = c.integration_id) \
WHERE c.factory_project_id = $2 AND c.integration_id = ANY($3::text[]) \
  AND EXISTS (SELECT 1 FROM projects p \
              WHERE p.id::text = c.factory_project_id AND p.org_id = $1) \
ORDER BY array_position($3::text[], c.integration_id), c.created_at, c.id, pr.created_at, pr.id";

#[derive(FromRow)]
struct ConnectionRow {
    id: String,
    factory_project_id: String,
    integration_id: String,
    installation_id: String,
    created_by_user_id: String,
    created_at: chrono::DateTime<chrono::Utc>,
    installation_integration_id: String,
    installation_org_id: String,
    connected_by_user_id: String,
    installation_external_id: String,
    account_name: Option<String>,
    account_type: Option<String>,
    installation_provider_metadata: Value,
    installation_created_at: chrono::DateTime<chrono::Utc>,
    project_repository_id: Option<String>,
    repository_id: Option<String>,
    branch: Option<String>,
    setup_command: Option<String>,
    teardown_command: Option<String>,
    position: Option<i32>,
    in_environment: Option<bool>,
    last_build_status: Option<String>,
    last_build_error: Option<String>,
    project_repository_created_at: Option<chrono::DateTime<chrono::Utc>>,
    project_repository_updated_at: Option<chrono::DateTime<chrono::Utc>>,
    repository_row_id: Option<String>,
    repository_installation_id: Option<String>,
    repository_external_id: Option<String>,
    slug: Option<String>,
    default_branch: Option<String>,
    repository_provider_metadata: Option<Value>,
    repository_created_at: Option<chrono::DateTime<chrono::Utc>>,
    repository_updated_at: Option<chrono::DateTime<chrono::Utc>>,
}

pub(super) fn date_string(value: &chrono::DateTime<chrono::Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn public_provider_metadata(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter(|(key, _)| {
                    !matches!(
                        key.to_ascii_lowercase().as_str(),
                        "accesstoken" | "refreshtoken" | "clientsecret" | "secret"
                    )
                })
                .map(|(key, value)| (key.clone(), public_provider_metadata(value)))
                .collect(),
        ),
        Value::Array(values) => Value::Array(values.iter().map(public_provider_metadata).collect()),
        other => other.clone(),
    }
}

fn connection_repository(row: &ConnectionRow) -> Option<Value> {
    row.project_repository_id.as_ref().map(|id| {
        let repository = row.repository_row_id.as_ref().map(|repository_id| {
            json!({
                "id": repository_id,
                "installationId": row.repository_installation_id,
                "externalId": row.repository_external_id,
                "slug": row.slug,
                "defaultBranch": row.default_branch,
                "providerMetadata": row.repository_provider_metadata.as_ref().map(public_provider_metadata),
                "createdAt": row.repository_created_at.as_ref().map(date_string),
                "updatedAt": row.repository_updated_at.as_ref().map(date_string)
            })
        });
        json!({
            "id": id,
            "connectionId": row.id,
            "repositoryId": row.repository_id,
            "branch": row.branch,
            "setupCommand": row.setup_command,
            "teardownCommand": row.teardown_command,
            "position": row.position.map_or(0, |value| value),
            "inEnvironment": row.in_environment.is_none_or(|value| value),
            "lastBuildStatus": match row.last_build_status.as_deref() {
                Some("configured") => "configured",
                Some("failed") => "failed",
                _ => "unbuilt"
            },
            "lastBuildError": row.last_build_error,
            "createdAt": row.project_repository_created_at.as_ref().map(date_string),
            "updatedAt": row.project_repository_updated_at.as_ref().map(date_string),
            "repository": repository
        })
    })
}

#[derive(Serialize)]
struct Connection {
    id: String,
    #[serde(rename = "factoryProjectId")]
    factory_project_id: String,
    #[serde(rename = "integrationId")]
    integration_id: String,
    #[serde(rename = "installationId")]
    installation_id: String,
    #[serde(rename = "createdByUserId")]
    created_by_user_id: String,
    #[serde(rename = "createdAt")]
    created_at: String,
    installation: Value,
    repositories: Vec<Value>,
}

pub(super) async fn catalog(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    integrations: &[&str],
    gitlab_host: Option<&str>,
    gitlab_oauth: Option<uuid::Uuid>,
) -> Result<Option<Value>, sqlx::Error> {
    if !is_uuid(project_id) {
        return Ok(None);
    }
    sqlx::query_scalar(
        r#"SELECT jsonb_build_object('installations', COALESCE((
            SELECT json_agg(json_build_object(
                'id', i.id, 'integrationId', i.integration_id,
                'connectionId', c.id, 'accountName', COALESCE(NULLIF(i.account_name, ''), i.external_id),
                'repositories', COALESCE((
                    SELECT json_agg(json_build_object(
                        'id', r.id, 'slug', r.slug, 'defaultBranch', r.default_branch,
                        'linkId', pr.id
                    ) ORDER BY r.slug, r.id)
                    FROM source_control_repositories r
                    LEFT JOIN factory_project_repositories pr ON pr.repository_id = r.id::text AND pr.connection_id = c.id::text
                    WHERE r.installation_id = i.id::text
                ), '[]'::json)
            ) ORDER BY i.integration_id, i.account_name, i.id)
            FROM source_control_installations i
            LEFT JOIN factory_project_source_control_connections c
              ON c.factory_project_id = p.id::text AND c.integration_id = i.integration_id AND c.installation_id = i.id::text
            WHERE i.org_id = p.org_id AND i.integration_id = ANY($3::text[])
        ), '[]'::json)) || jsonb_strip_nulls(jsonb_build_object('gitlabInstallationId', (
            SELECT i.id FROM source_control_installations i
            WHERE i.org_id = p.org_id AND i.integration_id = 'gitlab' AND i.integration_id = ANY($3::text[])
              AND i.external_id = COALESCE('oauth:' || $5::uuid::text, 'direct')
              AND (i.provider_metadata->>'oauthConnectionId') IS NOT DISTINCT FROM $5::uuid::text
              AND i.provider_metadata->'host' = to_jsonb($4::text)
        )))
        FROM projects p WHERE p.org_id = $1 AND p.id = $2::uuid"#,
    )
    .bind(org_id)
    .bind(project_id)
    .bind(integrations)
    .bind(gitlab_host)
    .bind(gitlab_oauth)
    .fetch_optional(pool)
    .await
}

pub(super) async fn intake_connections(
    pool: &PgPool,
    org: &str,
    project: &str,
    provider: &str,
) -> Result<Vec<Value>, scarlett_runtime::integration_core::Failure> {
    let result = connections(pool, org, project, &[provider])
        .await
        .map_err(|e| scarlett_runtime::integration_core::Failure(e.to_string()))?;
    Ok(match result {
        Some(mut value) => match value["connections"].take() {
            Value::Array(rows) => rows,
            _ => Vec::new(),
        },
        None => Vec::new(),
    })
}

pub(super) async fn connections(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    integrations: &[&str],
) -> Result<Option<Value>, sqlx::Error> {
    if !is_uuid(project_id) {
        return Ok(None);
    }
    let rows = sqlx::query_as::<_, ConnectionRow>(CONNECTIONS_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(integrations)
        .fetch_all(pool)
        .await?;
    let mut connections: Vec<Connection> = Vec::new();
    for row in rows {
        let index = connections
            .iter()
            .position(|connection| connection.id == row.id);
        let repository = connection_repository(&row);
        match index {
            Some(index) => {
                if let Some(repository) = repository {
                    connections[index].repositories.push(repository);
                }
            }
            None => {
                connections.push(Connection {
                    id: row.id,
                    factory_project_id: row.factory_project_id.clone(),
                    integration_id: row.integration_id.clone(),
                    installation_id: row.installation_id.clone(),
                    created_by_user_id: row.created_by_user_id.clone(),
                    created_at: date_string(&row.created_at),
                    installation: json!({
                        "id": row.installation_id,
                        "integrationId": row.installation_integration_id,
                        "orgId": row.installation_org_id,
                        "connectedByUserId": row.connected_by_user_id,
                        "externalId": row.installation_external_id,
                        "accountName": row.account_name,
                        "accountType": row.account_type,
                        "providerMetadata": public_provider_metadata(&row.installation_provider_metadata),
                        "createdAt": date_string(&row.installation_created_at)
                    }),
                    repositories: repository.into_iter().collect(),
                });
            }
        }
    }
    let project_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_one(pool)
    .await?;
    Ok(project_exists.then(|| json!({"connections": connections})))
}

#[derive(FromRow)]
struct SettingsRow {
    setup_command: Option<String>,
    teardown_command: Option<String>,
}

pub(super) async fn settings(
    pool: &PgPool,
    org_id: &str,
    repository_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if !is_uuid(repository_id) {
        return Ok(None);
    }
    let rows = sqlx::query_as::<_, SettingsRow>(
        "SELECT pr.setup_command, pr.teardown_command \
         FROM factory_project_repositories pr \
         JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
         JOIN source_control_installations i ON i.id::text = c.installation_id \
         WHERE pr.id = $2::uuid AND i.org_id = $1 AND i.integration_id = c.integration_id \
           AND EXISTS (SELECT 1 FROM projects p \
                       WHERE p.id::text = c.factory_project_id AND p.org_id = $1) \
         ORDER BY c.integration_id",
    )
    .bind(org_id)
    .bind(repository_id)
    .fetch_all(pool)
    .await?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(
            json!({"setupCommand": row.setup_command, "teardownCommand": row.teardown_command}),
        )),
        _ => Ok(Some(json!({"error": "ambiguous_project_repository"}))),
    }
}
