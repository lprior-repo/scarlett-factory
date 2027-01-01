use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

use super::{ProjectReads, factory_projects::is_uuid, factory_source_control_reads, native_json};

const LOCAL_ORG: &str = "local";
const LOCAL_USER: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

#[derive(FromRow)]
struct ConnectionRow {
    id: String,
    factory_project_id: String,
    integration_id: String,
    installation_id: String,
    created_by_user_id: String,
    created_at: chrono::DateTime<chrono::Utc>,
}

pub(super) async fn handle(storage: ProjectReads, project_id: &str, request: Request) -> Response {
    let headers = request.headers().clone();
    let Ok(bytes) = to_bytes(request.into_body(), BODY_LIMIT).await else {
        return invalid(&headers);
    };
    let input = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| parse_input(&value));
    if !is_uuid(project_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            &headers,
        );
    }
    let Some((integration_id, installation_id)) = input else {
        return invalid(&headers);
    };
    if !storage.integrations.contains(&integration_id.as_str()) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Source-control integration not found"}),
            &headers,
        );
    }
    match insert_connection(&storage.pool, project_id, &integration_id, &installation_id).await {
        Ok(Ok(row)) => native_json(
            StatusCode::CREATED,
            json!({"connection": connection_json(&row)}),
            &headers,
        ),
        Ok(Err(missing)) => native_json(StatusCode::NOT_FOUND, json!({"error": missing}), &headers),
        Err(error) => internal(&error, &headers),
    }
}

fn parse_input(value: &Value) -> Option<(String, String)> {
    let object = value.as_object()?;
    let integration_id = object.get("integrationId")?.as_str()?.trim();
    let installation_id = object.get("installationId")?.as_str()?;
    if integration_id.is_empty() || !is_uuid(installation_id) {
        return None;
    }
    Some((integration_id.to_owned(), installation_id.to_owned()))
}

/// The connection, or what it needs that does not exist.
async fn insert_connection(
    pool: &PgPool,
    project_id: &str,
    integration_id: &str,
    installation_id: &str,
) -> Result<Result<ConnectionRow, &'static str>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *transaction)
        .await?;
    let project = sqlx::query_scalar::<_, String>(
        "SELECT id::text FROM factory_projects \
         WHERE org_id = $1 AND id = $2::uuid FOR UPDATE",
    )
    .bind(LOCAL_ORG)
    .bind(project_id)
    .fetch_optional(&mut *transaction)
    .await?;
    if project.is_none() {
        transaction.rollback().await?;
        return Ok(Err("Project not found"));
    }
    let installed = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM source_control_installations \
         WHERE id = $1::uuid AND org_id = $2 AND integration_id = $3)",
    )
    .bind(installation_id)
    .bind(LOCAL_ORG)
    .bind(integration_id)
    .fetch_one(&mut *transaction)
    .await?;
    if !installed {
        transaction.rollback().await?;
        return Ok(Err("Source-control installation not found"));
    }
    const COLUMNS: &str = "id::text AS id, factory_project_id, integration_id, \
        installation_id, created_by_user_id, created_at";
    let inserted = sqlx::query_as::<_, ConnectionRow>(&format!(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, now()) \
         ON CONFLICT (factory_project_id, integration_id, installation_id) DO NOTHING \
         RETURNING {COLUMNS}"
    ))
    .bind(project_id)
    .bind(integration_id)
    .bind(installation_id)
    .bind(LOCAL_USER)
    .fetch_optional(&mut *transaction)
    .await?;
    if let Some(row) = inserted {
        transaction.commit().await?;
        return Ok(Ok(row));
    }
    let existing = sqlx::query_as::<_, ConnectionRow>(&format!(
        "SELECT {COLUMNS} FROM factory_project_source_control_connections \
         WHERE factory_project_id = $1 AND integration_id = $2 AND installation_id = $3"
    ))
    .bind(project_id)
    .bind(integration_id)
    .bind(installation_id)
    .fetch_one(&mut *transaction)
    .await?;
    transaction.commit().await?;
    Ok(Ok(existing))
}

fn connection_json(row: &ConnectionRow) -> Value {
    json!({
        "id": row.id,
        "factoryProjectId": row.factory_project_id,
        "integrationId": row.integration_id,
        "installationId": row.installation_id,
        "createdByUserId": row.created_by_user_id,
        "createdAt": factory_source_control_reads::date_string(&row.created_at),
    })
}

fn invalid(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "invalid_source_control_connection"}),
        headers,
    )
}

fn internal(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!("Native source-control connection create failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message":"Internal server error"}),
        headers,
    )
}
