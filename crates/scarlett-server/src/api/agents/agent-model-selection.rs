use super::super::{request_gate, agents as agents, native_json};
use super::{ProjectReads, invalid_issues, mutations, read_body, received, response};
use crate::units::contract::agent_api::stored_scope::StoredScope;
use axum::{
    extract::{Extension, Path, Request},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{OnceCell, RwLock};

pub(in crate::units) struct Selections {
    pool: PgPool,
    map: OnceCell<RwLock<Projects>>,
}

type Projects = HashMap<(String, String), HashMap<String, Selection>>;

fn key(scope: &StoredScope) -> (String, String) {
    (scope.org_id().to_owned(), scope.project_key().to_owned())
}

#[derive(Clone, Default)]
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

fn candidates(selection: Option<&Selection>, agent: &Value) -> Vec<String> {
    if let Some(model) = selection.and_then(|s| s.model.clone()) {
        return vec![model];
    }
    let list = selection
        .and_then(|s| s.list.as_ref())
        .or_else(|| agent.get("modelList"))
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty());
    match list {
        Some(entries) => entries
            .iter()
            .filter(|entry| entry["enabled"] != false)
            .filter_map(|entry| {
                let model = entry.get("model").unwrap_or(entry);
                Some(format!(
                    "{}/{}",
                    model["provider"].as_str()?,
                    model["modelId"].as_str()?
                ))
            })
            .collect(),
        None => effective(selection, agent)
            .map(|(provider, id)| format!("{provider}/{id}"))
            .into_iter()
            .collect(),
    }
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
    map: &'a Projects,
    scope: &StoredScope,
    id: &str,
    agent: &Value,
) -> Option<&'a Selection> {
    map.get(&key(scope))?
        .get(id)
        .filter(|s| s.version.as_deref() == version(agent))
}

type Row = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<Value>,
);

async fn load(pool: &PgPool) -> Result<RwLock<Projects>, sqlx::Error> {
    let rows = sqlx::query_as::<_, Row>(
        "SELECT org_id, project_id::text, agent_id, version_id, model, model_list \
         FROM public.scarlett_agent_model_selections \
         WHERE org_id IS NOT NULL AND project_id IS NOT NULL",
    )
    .fetch_all(pool)
    .await?;
    let mut projects = Projects::new();
    for (org, project, id, version, model, list) in rows {
        projects.entry((org, project)).or_default().insert(
            id,
            Selection {
                version,
                model,
                list,
            },
        );
    }
    Ok(RwLock::new(projects))
}

async fn save(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    selection: &Selection,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_agent_model_selections \
             (org_id, project_id, agent_id, version_id, model, model_list, updated_at) \
         VALUES ($1, $2::uuid, $3, $4, $5, $6, now()) \
         ON CONFLICT (org_id, project_id, agent_id) DO UPDATE SET \
             version_id = EXCLUDED.version_id, model = EXCLUDED.model, \
             model_list = EXCLUDED.model_list, updated_at = now()",
    )
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(id)
    .bind(&selection.version)
    .bind(&selection.model)
    .bind(&selection.list)
    .execute(pool)
    .await?;
    Ok(())
}

fn storage_failure(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "agent model selection storage failed");
    response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}

impl Selections {
    pub(in crate::units) fn new(pool: PgPool) -> Self {
        Self {
            pool,
            map: OnceCell::new(),
        }
    }
    async fn map(&self) -> Result<&RwLock<Projects>, sqlx::Error> {
        self.map.get_or_try_init(|| load(&self.pool)).await
    }
    pub(in crate::units) async fn project_all(
        &self,
        scope: &StoredScope,
        agents: &mut Map<String, Value>,
    ) -> Result<(), sqlx::Error> {
        match self.map().await {
            Ok(map) => {
                let map = map.read().await;
                for (id, agent) in agents {
                    project(current(&map, scope, id, agent), agent);
                }
                Ok(())
            }
            Err(error) => {
                for (_, agent) in agents {
                    project(None, agent);
                }
                Err(error)
            }
        }
    }
    pub(in crate::units) async fn project(
        &self,
        scope: &StoredScope,
        id: &str,
        agent: &mut Value,
        pinned: bool,
    ) -> Result<(), sqlx::Error> {
        if pinned {
            project(None, agent);
            return Ok(());
        }
        let map = self.map().await?.read().await;
        project(current(&map, scope, id, agent), agent);
        Ok(())
    }
    pub(in crate::units) async fn generation_config(
        state: Option<&Self>,
        scope: &StoredScope,
        id: &str,
        agent: &mut Value,
        pinned: bool,
    ) -> Result<Option<String>, sqlx::Error> {
        let map = match state {
            Some(state) if !pinned => Some(state.map().await?.read().await),
            _ => None,
        };
        let selection = map.as_ref().and_then(|map| current(map, scope, id, agent));
        let model = effective(selection, agent).map(|(provider, id)| format!("{provider}/{id}"));
        if let Some(selection) = selection {
            if selection.model.is_some() {
                if let Some(fields) = agent.as_object_mut() {
                    fields.shift_remove("modelList");
                }
            } else if let Some(list) = &selection.list {
                agent["modelList"] = list.clone();
            }
        }
        Ok(model)
    }

    pub(in crate::units) async fn generation(
        state: Option<&Self>,
        scope: Option<&StoredScope>,
        id: &str,
        agent: &Value,
        pinned: bool,
    ) -> Result<Option<String>, sqlx::Error> {
        let map = match state.zip(scope) {
            Some((state, scope)) if !pinned => Some((state.map().await?.read().await, scope)),
            _ => None,
        };
        let selection = map
            .as_ref()
            .and_then(|(map, scope)| current(map, scope, id, agent));
        Ok(effective(selection, agent).map(|(provider, id)| format!("{provider}/{id}")))
    }
    pub(in crate::units) async fn candidates(
        &self,
        scope: &StoredScope,
        id: &str,
        agent: &Value,
    ) -> Result<Vec<String>, sqlx::Error> {
        let map = self.map().await?.read().await;
        Ok(candidates(current(&map, scope, id, agent), agent))
    }
    async fn change(
        &self,
        scope: &StoredScope,
        id: String,
        version: Option<String>,
        change: impl FnOnce(&mut Selection),
    ) -> Result<(), sqlx::Error> {
        let mut map = self.map().await?.write().await;
        let mut entry = map
            .get(&key(scope))
            .and_then(|agents| agents.get(&id))
            .filter(|entry| entry.version == version)
            .cloned()
            .unwrap_or_else(|| Selection {
                version,
                ..Selection::default()
            });
        change(&mut entry);
        save(&self.pool, scope, &id, &entry).await?;
        map.entry(key(scope)).or_default().insert(id, entry);
        Ok(())
    }
    async fn reset(&self, scope: &StoredScope, id: &str) -> Result<(), sqlx::Error> {
        let mut map = self.map().await?.write().await;
        sqlx::query(
            "DELETE FROM public.scarlett_agent_model_selections \
             WHERE org_id = $1 AND project_id = $2::uuid AND agent_id = $3",
        )
        .bind(scope.org_id())
        .bind(scope.project_key())
        .bind(id)
        .execute(&self.pool)
        .await?;
        if let Some(agents) = map.get_mut(&key(scope)) {
            agents.remove(id);
        }
        Ok(())
    }
}

#[derive(serde::Deserialize)]
pub(in crate::units) struct Params {
    agent_id: String,
    model_config_id: Option<String>,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(selections): Extension<Arc<Selections>>,
    Path(params): Path<Params>,
    request: Request,
) -> Response {
    if !request_gate::local_request(&request) {
        return response(StatusCode::UNAUTHORIZED, "unauthorized", request.headers());
    }
    let id = params.agent_id;
    let headers = request.headers().clone();
    let scope = match StoredScope::require(request.extensions(), &headers) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let registered = agents::agent_is_registered(&id);
    let version = if registered {
        None
    } else {
        match super::editor_agent_in(&storage.pool, Some(&scope), &id, "published", None).await {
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
        if let Err(error) = selections.reset(&scope, &id).await {
            return storage_failure(error, &headers);
        }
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
        if let Err(error) = selections
            .change(&scope, id, version, |entry| {
                entry.model = Some(format!("{provider}/{name}"))
            })
            .await
        {
            return storage_failure(error, &headers);
        }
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
        let mut map = match selections.map().await {
            Ok(map) => map.write().await,
            Err(error) => return storage_failure(error, &headers),
        };
        let mut list = map
            .get(&key(&scope))
            .and_then(|agents| agents.get(&id))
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
        let selection = Selection {
            list: Some(list),
            ..Selection::default()
        };
        if let Err(error) = save(&selections.pool, &scope, &id, &selection).await {
            return storage_failure(error, &headers);
        }
        map.entry(key(&scope)).or_default().insert(id, selection);
        return message(edit.message(), &headers);
    }
    match mutations::edit_model_list(&storage.pool, &scope, &id, &headers, |list| {
        edit.apply(list, &headers)
    })
    .await
    {
        Ok((active, list)) => {
            let saved = selections
                .change(&scope, id, active, |entry| {
                    entry.list = Some(list);
                    entry.model = None;
                })
                .await;
            match saved {
                Ok(()) => message(edit.message(), &headers),
                Err(error) => storage_failure(error, &headers),
            }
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
        if let Some(config) = config.as_object_mut() {
            config.remove("provider");
            config.remove("modelId");
        }
        let target = &mut config["model"];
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
