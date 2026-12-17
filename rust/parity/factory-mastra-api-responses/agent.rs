use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::Value;
use sqlx::PgPool;

use super::{Create, compose, error, internal, unsupported};
use super::super::factory_mastra_api_agents::agent_is_registered;
use super::super::factory_mastra_api_stored_agents::{get_resolved, tool_policy::ToolPolicy};

pub(super) struct Agent {
    pub config: Value,
    pub model: String,
    pub version: String,
    pub tool_policy: ToolPolicy,
}

pub(super) fn visible(author: Option<&str>, visibility: Option<&str>, caller: &str) -> bool {
    author.is_none_or(|author| author == caller) || visibility == Some("public")
}

pub(super) async fn resolve(
    pool: &PgPool,
    input: &Create<'_>,
    caller: &str,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Agent, Response> {
    let id = input.agent_id.ok_or_else(|| super::body_issue(headers, "agent_id", "Agent ID is required"))?;
    if agent_is_registered(id) {
        return Err(unsupported(headers, "configured agent tools or processors"));
    }
    let config = get_resolved(pool, id, "published").await.map_err(|source| internal(headers, &source))?;
    let mut config = config.filter(|config| config["status"] == "published" && visible(
        config["authorId"].as_str(), config["visibility"].as_str(), caller,
    )).ok_or_else(|| error(StatusCode::NOT_FOUND, headers, format!("Agent with id {id} not found")))?;
    let version = config["resolvedVersionId"].as_str().filter(|version| !version.is_empty())
        .ok_or_else(|| unsupported(headers, "published agent version"))?.to_owned();
    let tool_policy = ToolPolicy::resolve(&config).map_err(|field| unsupported(headers, field))?;
    let model = check_config(&config, input.model, input.store).map_err(|field| unsupported(headers, field))?;
    compose::resolve(pool, &mut config["instructions"], compose::Inputs {
        scope: caller, body: input.request_context, query,
    })
        .await.map_err(|source| match source {
            compose::Error::Storage(_) => internal(headers, &source),
            _ => error(StatusCode::BAD_REQUEST, headers, source.to_string()),
        })?;
    Ok(Agent { config, model, version, tool_policy })
}

fn check_config(config: &Value, model_override: Option<&str>, store: bool) -> Result<String, &'static str> {
    for field in ["modelList", "workflows", "agents", "integrationTools", "toolProviders", "inputProcessors", "outputProcessors", "scorers", "requestContextSchema", "mcpClients", "workspace", "skills", "durable", "browser"] {
        if !matches!(config.get(field), None | Some(Value::Null))
            && !empty_container(&config[field])
            && !(matches!(field, "browser" | "durable") && config[field] == false)
        {
            return Err(field);
        }
    }
    if !matches!(config["instructions"], Value::String(_) | Value::Array(_)) {
        return Err("configured instructions");
    }
    if (store || !config["memory"].is_null()) && !plain_memory(&config["memory"]) {
        return Err("supported inline agent memory is required");
    }
    let fields = config["model"].as_object().ok_or("configured model")?;
    if fields.len() != 2 || fields.get("provider").and_then(Value::as_str) != Some("openai") {
        return Err("configured model");
    }
    let name = fields.get("name").and_then(Value::as_str).filter(|model| valid_model_id(model)).ok_or("configured model")?;
    let model = match model_override {
        None => name,
        Some(model) => model.strip_prefix("openai/").filter(|model| valid_model_id(model)).ok_or("model override")?,
    };
    Ok(model.to_owned())
}

fn empty_container(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.is_empty()) || value.as_array().is_some_and(|values| values.is_empty())
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty() && model.len() <= 256 && model.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

fn plain_memory(value: &Value) -> bool {
    let Some(fields) = value.as_object() else { return false; };
    let fields = match fields.get("type").and_then(Value::as_str) {
        Some("inline") if fields.len() == 2 => match fields.get("config").and_then(Value::as_object) {
            Some(fields) => fields,
            None => return false,
        },
        None => fields,
        _ => return false,
    };
    fields.iter().all(|(key, value)| match key.as_str() {
        "options" => value.as_object().is_some_and(|options| options.iter().all(|(key, value)| match key.as_str() {
            "readOnly" | "generateTitle" | "semanticRecall" => value.as_bool() == Some(false),
            "lastMessages" => value.as_bool() == Some(false) || value.as_u64().is_some(),
            _ => false,
        })),
        "vector" | "observationalMemory" => value.as_bool() == Some(false),
        _ => false,
    })
}
