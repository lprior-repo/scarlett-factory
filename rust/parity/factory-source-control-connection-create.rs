//! Database-only creation of a project's source-control connection.

use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

const LOCAL_ORG: &str = "local";
const LOCAL_USER: &str = "local";

pub(super) enum Create {
    Created(Value),
    Invalid,
    IntegrationNotFound,
    InstallationNotFound,
}

/// Parses the body exactly as the original does: unreadable or ill-shaped input is one invalid answer.
fn parse_input(bytes: &[u8]) -> Option<(String, String)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let input = value.as_object()?;
    let integration_id = input.get("integrationId")?.as_str()?.trim();
    if integration_id.is_empty() {
        return None;
    }
    let installation_id = input.get("installationId")?.as_str()?;
    if !is_uuid(installation_id) {
        return None;
    }
    Some((integration_id.to_owned(), installation_id.to_owned()))
}

pub(super) async fn create(
    pool: &PgPool,
    project_id: &str,
    integrations: &[&str],
    bytes: &[u8],
) -> Result<Create, sqlx::Error> {
    let Some((integration_id, installation_id)) = parse_input(bytes) else {
        return Ok(Create::Invalid);
    };
    if !integrations.contains(&integration_id.as_str()) {
        return Ok(Create::IntegrationNotFound);
    }
    let installation_exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM source_control_installations \
         WHERE id = $1::uuid AND integration_id = $2 AND org_id = $3)",
    )
    .bind(&installation_id)
    .bind(&integration_id)
    .bind(LOCAL_ORG)
    .fetch_one(pool)
    .await?;
    if !installation_exists {
        return Ok(Create::InstallationNotFound);
    }
    // A duplicate link answers with the existing row, as the original's unique-violation path does.
    let row = sqlx::query_as::<
        _,
        (String, String, String, String, String, chrono::DateTime<chrono::Utc>),
    >(
        "WITH inserted AS ( \
           INSERT INTO factory_project_source_control_connections \
             (factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
           VALUES ($1, $2, $3, $4, $5) \
           ON CONFLICT (factory_project_id, integration_id, installation_id) DO NOTHING \
           RETURNING id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         SELECT id::text, factory_project_id, integration_id, installation_id, created_by_user_id, created_at \
           FROM inserted \
         UNION ALL \
         SELECT id::text, factory_project_id, integration_id, installation_id, created_by_user_id, created_at \
           FROM factory_project_source_control_connections \
          WHERE factory_project_id = $1 AND integration_id = $2 AND installation_id = $3 \
            AND NOT EXISTS (SELECT 1 FROM inserted) \
         LIMIT 1",
    )
    .bind(project_id)
    .bind(&integration_id)
    .bind(&installation_id)
    .bind(LOCAL_USER)
    .bind(chrono::Utc::now())
    .fetch_one(pool)
    .await?;
    Ok(Create::Created(json!({
        "connection": {
            "id": row.0,
            "factoryProjectId": row.1,
            "integrationId": row.2,
            "installationId": row.3,
            "createdByUserId": row.4,
            "createdAt": row.5.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        }
    })))
}
