use super::{
    Extension, Path, ProjectReads, Request, Response, StatusCode, StoredScope, Value,
    agent_plan_file, browser, invalid_query, json, native_json, normalized_query, not_found,
    optional_execution_enum_issue, optional_string_schema_issue, rendered_agent,
    required_execution_type_issue, resolve_request_auth, route_gate_failure, serialized_read,
    snapshot_unavailable,
};
use crate::units::factory_scarlett_api_stored_agents as stored;

pub(super) async fn agent_detail(
    storage: &ProjectReads,
    scope: &StoredScope,
    id: &str,
    query: &serde_json::Map<String, Value>,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = rendered_agent("agentDetails", id) {
        return Ok(Some(agent));
    }
    let status = query
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("published");
    let version = query
        .get("versionId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let owned = stored::editor_agent_in(&storage.pool, Some(scope), id, status, version).await?;
    if let Some(mut agent) = owned.filter(|agent| agent["resolvedVersionId"].is_string()) {
        stored::mark_editor_capabilities(&mut agent);
        return Ok(Some(agent));
    }
    if version.is_some() || status != "published" {
        return Ok(None);
    }
    let mut public = stored::published_agent_in(&storage.pool, Some(scope), id).await?;
    if let Some(agent) = public.as_mut() {
        agent["source"] = json!("stored");
    }
    Ok(public)
}

pub(in crate::units) async fn get_agent(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<
        std::sync::Arc<crate::units::factory_scarlett_api_stored_agents::models::Selections>,
    >,
    Path(agent_id): Path<String>,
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
    let issues =
        optional_execution_enum_issue("status", query.get("status"), &["draft", "published"])
            .into_iter()
            .chain(optional_string_schema_issue(
                "versionId",
                query.get("versionId"),
            ))
            .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    match agent_detail(&storage, &scope, &agent_id, &query).await {
        Ok(Some(mut agent)) => {
            let pinned = query.contains_key("versionId") || query.contains_key("status");
            if let Err(error) = models.project(&scope, &agent_id, &mut agent, pinned).await {
                tracing::error!(%error, "agent model selection read failed");
                return snapshot_unavailable(&request);
            }
            if agent["source"] == "stored" {
                let auth = resolve_request_auth(&request).ok();
                return match serialized_read::project(
                    &storage,
                    &scope,
                    &agent_id,
                    agent,
                    request.extensions(),
                    request.uri(),
                    auth.as_ref(),
                    super::factory_scarlett_api_stored_resources::requested_project(
                        request.headers(),
                    ),
                )
                .await
                {
                    Ok(agent) => native_json(StatusCode::OK, agent, request.headers()),
                    Err(error) => {
                        tracing::warn!(%error, "stored agent detail resolution failed");
                        snapshot_unavailable(&request)
                    }
                };
            }
            browser::add_tools(request.extensions(), &agent_id, &mut agent);
            native_json(StatusCode::OK, agent, request.headers())
        }
        Ok(None) => not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => snapshot_unavailable(&request),
    }
}

pub(in crate::units) async fn get_agent_plan(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let scope = match StoredScope::require(&storage.pool, &request, request.headers()).await {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let mut query = normalized_query(&request);
    let issues =
        required_execution_type_issue("path", query.get("path"), "string", Value::is_string)
            .into_iter()
            .chain(optional_execution_enum_issue(
                "status",
                query.get("status"),
                &["draft", "published"],
            ))
            .chain(optional_string_schema_issue(
                "versionId",
                query.get("versionId"),
            ))
            .collect();
    if let Some(response) = invalid_query(issues, &request) {
        return response;
    }
    let Some(Value::String(path)) = query.remove("path") else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid plan path"}),
            request.headers(),
        );
    };
    match agent_detail(&storage, &scope, &agent_id, &query).await {
        Ok(Some(agent)) => agent_plan_file::read(&storage, &agent, path, request).await,
        Ok(None) => not_found(format!("Agent with id {agent_id} not found"), &request),
        Err(_) => snapshot_unavailable(&request),
    }
}
