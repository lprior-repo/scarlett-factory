use super::{
    Extension, ProjectReads, Request, Response, StatusCode, Value, agent_is_registered, browser,
    invalid_query, json, native_json, normalized_query, optional_string_schema_issue, registry,
    rendered_agents, resolve_request_auth, route_gate_failure, serialized_read,
    snapshot_unavailable,
};
use crate::units::factory_request_auth::LOCAL_USER_ID;
use sqlx::{PgPool, Row};

pub(in crate::units) async fn list_agents(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<
        std::sync::Arc<crate::units::factory_scarlett_api_stored_agents::models::Selections>,
    >,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let query = normalized_query(&request);
    let issues = optional_string_schema_issue("partial", query.get("partial"))
        .into_iter()
        .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    let key = if query.get("partial").and_then(Value::as_str) == Some("true") {
        "partialAgents"
    } else {
        "agents"
    };
    let mut agents = rendered_agents(key);
    let stored = match crate::units::factory_scarlett_api_stored_agents::editor_agents(&storage.pool).await
    {
        Ok(agents) => agents,
        Err(_) => return snapshot_unavailable(&request),
    };
    if let Some(agents) = agents.as_object_mut() {
        for mut agent in stored {
            let Some(id) = agent.get("id").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            crate::units::factory_scarlett_api_stored_agents::mark_editor_capabilities(&mut agent);
            agents.entry(id).or_insert(agent);
        }
        if key == "agents"
            && let Some(agent) = agents.get_mut("code-agent")
        {
            browser::add_tools(request.extensions(), "code-agent", agent);
        }
        if let Err(error) = models.project_all(agents).await {
            tracing::error!(%error, "agent model selection read failed");
            return snapshot_unavailable(&request);
        }
        let auth = resolve_request_auth(&request).ok();
        let stored = agents
            .iter()
            .filter(|(_, agent)| agent["source"] == "stored")
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in stored {
            let Some(agent) = agents.get_mut(&id).map(Value::take) else {
                continue;
            };
            match serialized_read::project(
                &storage,
                &id,
                agent,
                request.extensions(),
                request.uri(),
                auth.as_ref(),
            )
            .await
            {
                Ok(mut agent) => {
                    if let Some(workflows) = agent["workflows"].as_object_mut() {
                        workflows
                            .values_mut()
                            .filter_map(Value::as_object_mut)
                            .for_each(|workflow| {
                                workflow.remove("steps");
                            });
                    }
                    agent["id"] = json!(id);
                    agents.insert(id, agent);
                }
                Err(error) => {
                    tracing::warn!(%error, agent = %id, "stored agent could not be listed");
                    agents.remove(&id);
                }
            }
        }
    }
    if key == "partialAgents" {
        omit_tool_schemas(&mut agents);
    }
    native_json(StatusCode::OK, agents, request.headers())
}

fn omit_tool_schemas(agents: &mut Value) {
    for tool in agents
        .as_object_mut()
        .into_iter()
        .flatten()
        .filter_map(|(_, agent)| agent.get_mut("tools"))
        .filter_map(Value::as_object_mut)
        .flatten()
        .map(|(_, tool)| tool)
        .filter_map(Value::as_object_mut)
    {
        for field in ["inputSchema", "outputSchema", "requestContextSchema"] {
            tool.remove(field);
        }
    }
}

pub(in crate::units) async fn list_agents_light(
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
