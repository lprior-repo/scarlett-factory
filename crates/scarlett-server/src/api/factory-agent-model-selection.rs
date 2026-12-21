use super::super::{factory_scarlett_api_agents as agents, factory_request_gate, native_json};
use super::{ProjectReads, Readiness, invalid_issues, mutations, read_body, received, response};
use axum::{
    extract::{Extension, Path, Request},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;

#[derive(Default)]
pub(in crate::units) struct Selections(RwLock<HashMap<String, Selection>>);

#[derive(Default)]
struct Selection {
    version: Option<String>,
    model: Option<String>,
    list: Option<Value>,
}

fn version(agent: &Value) -> Option<&str> {
    agent.get("resolvedVersionId").and_then(Value::as_str)
}

fn list_model(list: &Value) -> Option<(&str, &str)> {
    let entry = list
        .as_array()?
        .iter()
        .find(|entry| entry["enabled"] != false)?;
    let model = entry.get("model").unwrap_or(entry);
    Some((model["provider"].as_str()?, model["modelId"].as_str()?))
}

fn effective<'a>(selection: Option<&'a Selection>, agent: &'a Value) -> Option<(&'a str, &'a str)> {
    if let Some(model) = selection.and_then(|s| s.model.as_deref()) {
        return model.split_once('/');
    }
    if let Some(list) = selection
        .and_then(|s| s.list.as_ref())
        .or_else(|| agent.get("modelList"))
        && list.as_array().is_some_and(|values| !values.is_empty())
    {
        return list_model(list);
    }
    Some((
        agent["model"]["provider"].as_str()?,
        agent["model"]["name"].as_str()?,
    ))
}

fn project(selection: Option<&Selection>, agent: &mut Value) {
    if let Some((provider, id)) = effective(selection, agent) {
        let (provider, id) = (json!(provider), json!(id));
        if agent["model"].is_object() || selection.is_some() {
            agent["model"]["provider"] = provider.clone();
            agent["model"]["name"] = id.clone();
        }
        agent["provider"] = provider;
        agent["modelId"] = id;
    }
    if let Some(list) = selection.and_then(|s| s.list.as_ref()) {
        agent["modelList"] = list.clone();
    }
    if let Some(entries) = agent.get_mut("modelList").and_then(Value::as_array_mut) {
        for entry in entries.iter_mut().filter_map(Value::as_object_mut) {
            if entry.contains_key("model") {
                continue;
            }
            let mut model = Map::new();
            for key in ["provider", "modelId", "modelVersion"] {
                if let Some(value) = entry.remove(key) {
                    model.insert(key.to_owned(), value);
                }
            }
            model.entry("modelVersion").or_insert_with(|| json!("v2"));
            entry.insert("model".to_owned(), Value::Object(model));
        }
    }
}

fn current<'a>(
    map: &'a HashMap<String, Selection>,
    id: &str,
    agent: &Value,
) -> Option<&'a Selection> {
    map.get(id)
        .filter(|s| s.version.as_deref() == version(agent))
}

impl Selections {
    pub(in crate::units) async fn project_all(&self, agents: &mut Map<String, Value>) {
        let map = self.0.read().await;
        for (id, agent) in agents {
            project(current(&map, id, agent), agent);
        }
    }
    pub(in crate::units) async fn project(&self, id: &str, agent: &mut Value, pinned: bool) {
        if pinned {
            project(None, agent);
            return;
        }
        let map = self.0.read().await;
        project(current(&map, id, agent), agent);
    }
    pub(in crate::units) async fn generation(
        state: Option<&Self>,
        id: &str,
        agent: &Value,
        pinned: bool,
    ) -> Option<String> {
        let map = match state {
            Some(state) if !pinned => Some(state.0.read().await),
            _ => None,
        };
        let selection = map.as_ref().and_then(|map| current(map, id, agent));
        effective(selection, agent).map(|(provider, id)| format!("{provider}/{id}"))
    }
    async fn change(
        &self,
        id: String,
        version: Option<String>,
        change: impl FnOnce(&mut Selection),
    ) {
        let mut map = self.0.write().await;
        let entry = map.entry(id).or_default();
        if entry.version != version {
            *entry = Selection {
                version,
                ..Selection::default()
            };
        }
        change(entry);
    }
}

#[derive(serde::Deserialize)]
pub(in crate::units) struct Params {
    agent_id: String,
    model_config_id: Option<String>,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(readiness): Extension<Arc<Readiness>>,
    Extension(selections): Extension<Arc<Selections>>,
    Path(params): Path<Params>,
    request: Request,
) -> Response {
    if !factory_request_gate::local_request(&request) {
        return response(StatusCode::UNAUTHORIZED, "unauthorized", request.headers());
    }
    let id = params.agent_id;
    let headers = request.headers().clone();
    let registered = agents::agent_is_registered(&id);
    let version = if registered {
        None
    } else {
        match super::editor_agent(&storage.pool, &readiness, &id, "published", None).await {
            Ok(Some(agent)) => version(&agent).map(str::to_owned),
            Ok(None) => {
                return response(
                    StatusCode::NOT_FOUND,
                    format!("Agent with id {id} not found"),
                    &headers,
                );
            }
            Err(_) => {
                return response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    &headers,
                );
            }
        }
    };
    let path = request.uri().path();
    if path.ends_with("/model/reset") {
        selections.0.write().await.remove(&id);
        return message("Agent model reset to original", &headers);
    }
    let select = params.model_config_id.is_none() && path.ends_with("/model");
    let body = match read_body(request, &headers).await {
        Ok(body) => body,
        Err(error) => return error,
    };
    let Some(body) = body.as_object() else {
        return agents::root_not_expected(received(&body), &headers);
    };
    if select {
        let issues: Vec<_> = ["modelId", "provider"]
            .into_iter()
            .filter_map(|key| string_issue(body, key))
            .collect();
        if !issues.is_empty() {
            return invalid_issues(issues, &headers);
        }
        let (Some(provider), Some(name)) = (body["provider"].as_str(), body["modelId"].as_str())
        else {
            return response(StatusCode::BAD_REQUEST, "Invalid model", &headers);
        };
        selections
            .change(id, version, |entry| {
                entry.model = Some(format!("{provider}/{name}"))
            })
            .await;
        return message("Agent model updated", &headers);
    }
    let edit = match ListEdit::parse(params.model_config_id.as_deref(), body, &headers) {
        Ok(edit) => edit,
        Err(error) => return error,
    };
    if registered {
        let agent = &agents::registry()["agentDetails"][&id];
        if agent["modelListEditable"] == false {
            return response(
                StatusCode::CONFLICT,
                "Agent model list is dynamic (model is a function) and cannot be edited",
                &headers,
            );
        }
        let mut map = selections.0.write().await;
        let mut list = map
            .get(&id)
            .and_then(|s| s.list.clone())
            .unwrap_or_else(|| agent["modelList"].clone());
        let Some(entries) = list.as_array_mut().filter(|entries| !entries.is_empty()) else {
            return response(
                StatusCode::BAD_REQUEST,
                "Agent model list is not found or empty",
                &headers,
            );
        };
        if let Err(error) = edit.apply(entries, &headers) {
            return error;
        }
        map.insert(
            id,
            Selection {
                list: Some(list),
                ..Selection::default()
            },
        );
        return message(edit.message(), &headers);
    }
    match mutations::edit_model_list(&storage.pool, &id, &headers, |list| {
        edit.apply(list, &headers)
    })
    .await
    {
        Ok((active, list)) => {
            selections
                .change(id, active, |entry| {
                    entry.list = Some(list);
                    entry.model = None;
                })
                .await;
            message(edit.message(), &headers)
        }
        Err(error) => error,
    }
}

enum ListEdit<'a> {
    Reorder(HashMap<&'a str, usize>),
    Update(&'a str, &'a Map<String, Value>),
}
impl<'a> ListEdit<'a> {
    fn parse(
        id: Option<&'a str>,
        body: &'a Map<String, Value>,
        headers: &HeaderMap,
    ) -> Result<Self, Response> {
        if let Some(id) = id {
            let issues = update_issues(body);
            if !issues.is_empty() {
                return Err(invalid_issues(issues, headers));
            }
            return Ok(Self::Update(id, body));
        }
        let Some(ids) = body.get("reorderedModelIds").and_then(Value::as_array) else {
            let kind = super::received_or_undefined(body.get("reorderedModelIds"));
            return Err(invalid_issues(
                vec![
                    json!({"field":"reorderedModelIds","message":format!("Invalid input: expected array, received {kind}")}),
                ],
                headers,
            ));
        };
        let mut order = HashMap::with_capacity(ids.len());
        for (index, value) in ids.iter().enumerate() {
            let Some(id) = value.as_str() else {
                return Err(invalid_issues(
                    vec![
                        json!({"field":format!("reorderedModelIds.{index}"),"message":format!("Invalid input: expected string, received {}",received(value))}),
                    ],
                    headers,
                ));
            };
            order.entry(id).or_insert(index);
        }
        Ok(Self::Reorder(order))
    }
    fn message(&self) -> &'static str {
        match self {
            Self::Reorder(_) => "Model list reordered",
            Self::Update(..) => "Model updated in model list",
        }
    }
    fn apply(&self, list: &mut [Value], headers: &HeaderMap) -> Result<(), Response> {
        match self {
            Self::Reorder(order) => {
                let rank = |entry: &Value| {
                    entry["id"]
                        .as_str()
                        .and_then(|id| order.get(id))
                        .copied()
                        .unwrap_or(usize::MAX)
                };
                if !list.iter().any(|entry| rank(entry) != usize::MAX) {
                    return Err(response(
                        StatusCode::BAD_REQUEST,
                        "Agent model list could not be reordered",
                        headers,
                    ));
                }
                list.sort_by_key(rank);
            }
            Self::Update(id, body) => {
                let Some(config) = list
                    .iter_mut()
                    .find(|entry| entry["id"].as_str() == Some(*id))
                else {
                    return Err(response(
                        StatusCode::NOT_FOUND,
                        format!("Model config with id {id} not found"),
                        headers,
                    ));
                };
                apply_model_update(config, body);
            }
        }
        Ok(())
    }
}
fn string_issue(body: &Map<String, Value>, field: &str) -> Option<Value> {
    match body.get(field) {
        Some(Value::String(value)) if !value.trim().is_empty() => None,
        Some(Value::String(_)) => {
            Some(json!({"field":field,"message":"Invalid input: expected non-empty string"}))
        }
        Some(value) => Some(
            json!({"field":field,"message":format!("Invalid input: expected string, received {}", received(value))}),
        ),
        None => Some(
            json!({"field":field,"message":"Invalid input: expected string, received undefined"}),
        ),
    }
}

fn update_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    if let Some(model) = body.get("model") {
        match model.as_object() {
            Some(model) => {
                issues.extend(["modelId", "provider"].into_iter().filter_map(|field| {
                    string_issue(model, field).map(|mut issue| {
                        issue["field"] = json!(format!("model.{field}"));
                        issue
                    })
                }));
            }
            None => issues.push(json!({"field":"model","message":format!("Invalid input: expected object, received {}", received(model))})),
        }
    }
    if let Some(retries) = body.get("maxRetries")
        && !retries.is_number()
    {
        issues.push(json!({"field":"maxRetries","message":format!("Invalid input: expected number, received {}", received(retries))}));
    }
    if let Some(enabled) = body.get("enabled")
        && !enabled.is_boolean()
    {
        issues.push(json!({"field":"enabled","message":format!("Invalid input: expected boolean, received {}", received(enabled))}));
    }
    issues
}

fn apply_model_update(config: &mut Value, body: &Map<String, Value>) {
    if let Some(model) = body.get("model").and_then(Value::as_object)
        && let (Some(provider), Some(model_id)) = (
            model.get("provider").and_then(Value::as_str),
            model.get("modelId").and_then(Value::as_str),
        )
        && !provider.is_empty()
        && !model_id.is_empty()
    {
        let target = if config["model"].is_object() {
            &mut config["model"]
        } else {
            &mut *config
        };
        target["provider"] = json!(provider);
        target["modelId"] = json!(model_id);
        if let Some(version) = model.get("modelVersion").filter(|v| v.is_string()) {
            target["modelVersion"] = version.clone();
        }
    }
    for field in ["maxRetries", "enabled"] {
        if let Some(value) = body.get(field) {
            config[field] = value.clone();
        }
    }
}

fn message(message: &str, headers: &HeaderMap) -> Response {
    native_json(StatusCode::OK, json!({"message":message}), headers)
}
