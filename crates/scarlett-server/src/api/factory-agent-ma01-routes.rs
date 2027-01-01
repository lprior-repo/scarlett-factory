use axum::extract::{Extension, Request};
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Router, routing::any};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use super::super::factory_request_auth::LOCAL_USER_ID;
use super::super::{ProjectReads, native_json};
use super::{agent_is_registered, registry, route_gate_failure};

pub(super) const LIGHT_PATH: &str = "/api/agents/list/light";

pub(super) fn router() -> Router<crate::original::Original> {
    Router::new().route(LIGHT_PATH, any(list_agents_light))
}

async fn list_agents_light(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let mut agents = registry()["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, agent)| {
            let entry = light_entry(agent.get("id").and_then(Value::as_str).unwrap_or(id), agent)?;
            Some((entry["id"].as_str()?.to_owned(), entry))
        })
        .collect::<serde_json::Map<_, _>>();
    match latest_light_agents(&storage.pool).await {
        Ok(stored) => {
            for agent in stored {
                let Some(id) = agent["id"].as_str() else {
                    continue;
                };
                if agents.contains_key(id) {
                    continue;
                }
                let Some(entry) = light_entry(id, &agent) else {
                    continue;
                };
                agents.insert(id.to_owned(), entry);
            }
        }
        Err(error) => {
            tracing::error!(%error, "Error listing stored agents:");
        }
    }
    native_json(StatusCode::OK, Value::Object(agents), request.headers())
}

fn light_entry(id: &str, agent: &Value) -> Option<Value> {
    let name = agent
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())?;
    let mut entry = serde_json::Map::new();
    entry.insert("id".to_owned(), json!(id));
    entry.insert("name".to_owned(), json!(name));
    for field in ["description", "metadata"] {
        if let Some(value) = agent.get(field).filter(|value| !value.is_null()) {
            entry.insert(field.to_owned(), value.clone());
        }
    }
    Some(Value::Object(entry))
}

async fn latest_light_agents(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query("SELECT to_jsonb(a) AS parent,to_jsonb(v) AS version FROM scarlett_agents a JOIN LATERAL (SELECT * FROM scarlett_agent_versions latest WHERE latest.\"agentId\"=a.id ORDER BY latest.\"versionNumber\" DESC LIMIT 1) v ON TRUE WHERE a.\"authorId\"=$1 OR a.visibility='public' OR a.\"authorId\" IS NULL ORDER BY a.\"createdAt\" DESC,a.id DESC")
        .bind(LOCAL_USER_ID)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let parent: Value = row.get("parent");
            let id = parent.get("id").and_then(Value::as_str)?;
            if agent_is_registered(id) {
                return None;
            }
            let version: Value = row.get("version");
            Some(light_stored_agent(parent, version))
        })
        .collect())
}

fn light_stored_agent(parent: Value, version: Value) -> Value {
    let mut entry = serde_json::Map::new();
    if let Some(id) = parent.get("id") {
        entry.insert("id".to_owned(), id.clone());
    }
    for field in ["name", "description"] {
        if let Some(value) = version.get(field).filter(|value| !value.is_null()) {
            entry.insert(field.to_owned(), value.clone());
        }
    }
    if let Some(value) = parent.get("metadata").filter(|value| !value.is_null()) {
        entry.insert("metadata".to_owned(), value.clone());
    }
    Value::Object(entry)
}

#[cfg(test)]
#[path = "factory-agent-ma01-tests.rs"]
mod tests;
