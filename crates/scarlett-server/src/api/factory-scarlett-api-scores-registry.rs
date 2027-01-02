use axum::{http::{HeaderMap, StatusCode}, response::Response};
use crate::request_view::RequestView;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::super::factory_request_auth::RequestAuth;
use super::super::parity::mastra::stored_scope::StoredScope;
use super::SCORERS;
use crate::units::native_json;

const STORED_LIMIT: i64 = 100;

#[derive(Debug)]
pub(super) struct StoredScorer {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) description: Option<String>,
    pub(super) scorer_type: String,
    pub(super) model: Option<Value>,
    pub(super) instructions: Option<String>,
}

fn stored_entry(row: StoredScorer) -> Option<Value> {
    if row.scorer_type != "llm-judge" {
        return None;
    }
    let instructions = row.instructions.filter(|value| !value.is_empty())?;
    let model = row.model?;
    let provider = model
        .get("provider")?
        .as_str()
        .filter(|value| !value.is_empty())?;
    let name = model
        .get("name")?
        .as_str()
        .filter(|value| !value.is_empty())?;
    let description = row
        .description
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("Custom LLM judge scorer: {}", row.name));
    Some(json!({
        "scorer": {"config": {
            "id": row.id,
            "name": row.name,
            "description": description,
            "type": "agent",
            "judge": {"model": format!("{provider}/{name}"), "instructions": instructions},
        }},
        "agentIds": [],
        "agentNames": [],
        "workflowIds": [],
        "isRegistered": true,
        "source": "stored",
    }))
}

pub(super) fn merge_stored(registry: &mut Map<String, Value>, row: StoredScorer) {
    let id = row.id.clone();
    let Some(entry) = stored_entry(row) else {
        return;
    };
    if let Some(existing) = registry.get_mut(&id) {
        if let Some(object) = existing.as_object_mut() {
            object.insert("isRegistered".to_owned(), Value::Bool(true));
        }
    } else {
        registry.insert(id, entry);
    }
}

async fn scope(
    pool: &PgPool,
    request: RequestView<'_>,
    auth: &RequestAuth,
    existing: Option<&StoredScope>,
) -> Result<Option<StoredScope>, Response> {
    let headers = request.headers;
    let Some(header) = headers.get("x-scarlett-project") else {
        return Ok(existing.cloned());
    };
    let project = header
        .to_str()
        .ok()
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Project not found"}),
                headers,
            )
        })?;
    let known = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id=$1 AND id=$2::uuid)",
    )
    .bind(&auth.org_id)
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(|error| {
        tracing::error!(%error, "scorer registry project scope lookup failed");
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal Server Error"}),
            headers,
        )
    })?;
    if !known {
        return Err(native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            headers,
        ));
    }
    Ok(Some(StoredScope::new(
        auth.org_id.clone(),
        project,
        auth.user_id.clone(),
    )))
}

async fn stored_rows(pool: &PgPool, scope: &StoredScope) -> Result<Vec<StoredScorer>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT d.id,v.name,v.description,v.type AS scorer_type,v.model,v.instructions
           FROM scarlett_scorer_definitions d
           JOIN LATERAL (
               SELECT l.name,l.description,l.type,l.model,l.instructions,l.id,l."versionNumber"
               FROM scarlett_scorer_definition_versions l
               WHERE l."scorerDefinitionId"=d.id
               ORDER BY CASE WHEN l.id=d."activeVersionId" THEN 0 ELSE 1 END,l."versionNumber" DESC
               LIMIT 1
           ) v ON TRUE
           WHERE d."organizationId"=$1 AND d."projectId"=$2
           ORDER BY d."createdAtZ" DESC,d.id ASC
           LIMIT $3"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(STORED_LIMIT)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(StoredScorer {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                scorer_type: row.try_get("scorer_type")?,
                model: row.try_get("model")?,
                instructions: row.try_get("instructions")?,
            })
        })
        .collect()
}

pub(super) async fn registry(
    pool: &PgPool,
    request: RequestView<'_>,
    headers: &HeaderMap,
    existing_scope: Option<&StoredScope>,
    auth: &RequestAuth,
    scorer_id: Option<&str>,
) -> Response {
    let mut registry: Map<String, Value> = match serde_json::from_str(SCORERS) {
        Ok(Value::Object(registry)) => registry,
        Ok(_) => {
            tracing::error!("Invalid embedded scorer registry: expected an object");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            );
        }
        Err(error) => {
            tracing::error!("Invalid embedded scorer registry: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            );
        }
    };
    let scope = match scope(pool, request, auth, existing_scope).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    if let Some(scope) = scope {
        match stored_rows(pool, &scope).await {
            Ok(rows) => {
                for row in rows {
                    merge_stored(&mut registry, row);
                }
            }
            Err(error) => tracing::error!(%error, "stored scorer registry lookup failed"),
        }
    }
    let body = match scorer_id {
        Some(id) => registry.get(id).cloned().unwrap_or(Value::Null),
        None => Value::Object(registry),
    };
    native_json(StatusCode::OK, body, headers)
}
