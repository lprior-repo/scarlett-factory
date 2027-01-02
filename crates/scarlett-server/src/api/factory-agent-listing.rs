use super::{
    Extension, ProjectReads, Request, Response, StatusCode, StoredScope, Value, browser,
    invalid_query, json, native_json, normalized_query, optional_string_schema_issue, registry,
    rendered_agents, resolve_request_auth, route_gate_failure, serialized_read,
};
use crate::units::factory_scarlett_api_stored_agents as stored_agents;

pub(in crate::units) async fn list_agents(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<std::sync::Arc<stored_agents::models::Selections>>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let scope = match StoredScope::require(&storage.pool, &request, request.headers()).await {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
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
    let stored = visible_stored_agents(&storage, &scope).await;
    if let Some(agents) = agents.as_object_mut() {
        for mut agent in stored {
            let Some(id) = agent.get("id").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if agent["authorId"]
                .as_str()
                .is_none_or(|author| author == scope.user_id())
            {
                stored_agents::mark_editor_capabilities(&mut agent);
            } else {
                agent["source"] = json!("stored");
            }
            agents.entry(id).or_insert(agent);
        }
        if key == "agents"
            && let Some(agent) = agents.get_mut("code-agent")
        {
            browser::add_tools(request.extensions(), "code-agent", agent);
        }
        if let Err(error) = models.project_all(&scope, agents).await {
            tracing::error!(%error, "agent model selections could not be read for the list");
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
                &scope,
                &id,
                agent,
                request.extensions(),
                request.uri(),
                auth.as_ref(),
                super::factory_scarlett_api_stored_resources::requested_project(request.headers()),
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
    let scope = match StoredScope::require(&storage.pool, &request, request.headers()).await {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let mut agents = registry()["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(id, agent)| {
            let entry = light_entry(agent.get("id").and_then(Value::as_str).unwrap_or(id), agent)?;
            Some((entry["id"].as_str()?.to_owned(), entry))
        })
        .collect::<serde_json::Map<_, _>>();
    for agent in visible_stored_agents(&storage, &scope).await {
        if let Some(id) = agent["id"].as_str()
            && !agents.contains_key(id)
            && let Some(entry) = light_entry(id, &agent)
        {
            agents.insert(id.to_owned(), entry);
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

async fn visible_stored_agents(storage: &ProjectReads, scope: &StoredScope) -> Vec<Value> {
    match stored_agents::editor_agents_in(&storage.pool, Some(scope), "draft").await {
        Ok(agents) => agents,
        Err(error) => {
            tracing::error!(%error, "stored agents could not be listed");
            Vec::new()
        }
    }
}

#[cfg(test)]
#[path = "factory-agent-ma01-tests.rs"]
mod tests;
