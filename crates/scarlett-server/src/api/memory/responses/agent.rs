use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::personal_models;
use super::super::agents::{agent_is_registered, rendered_agent};
use super::super::stored_agents::{
    get_resolved_in,
    models::Selections,
    tool_policy::{ToolPolicy, ToolSupport},
};
use super::super::contract::agent_api::stored_scope::StoredScope;
use super::{
    Create, body_issue, compose, empty_container, error, internal, plain_memory, unsupported,
    valid_model_id,
};

pub(super) const CODE_AGENT: &str = "code-agent";
pub(super) const CODE_AGENT_VERSION: &str = concat!("builtin-", env!("CARGO_PKG_VERSION"));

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
    scope: &StoredScope,
    selections: Option<&Selections>,
    id: &str,
    input: &Create<'_>,
    caller: &str,
    headers: &HeaderMap,
    query: Option<&str>,
) -> Result<Agent, Response> {
    if agent_is_registered(id) {
        return registered(pool, selections, Some(scope), id, input.model, headers).await;
    }
    let config = get_resolved_in(pool, Some(scope), id, "published")
        .await
        .map_err(|source| internal(headers, &source))?;
    let mut config = config
        .filter(|config| {
            config["status"] == "published"
                && visible(
                    config["authorId"].as_str(),
                    config["visibility"].as_str(),
                    caller,
                )
        })
        .ok_or_else(|| {
            error(
                StatusCode::NOT_FOUND,
                headers,
                format!("Agent with id {id} not found"),
            )
        })?;
    let version = config["resolvedVersionId"]
        .as_str()
        .filter(|version| !version.is_empty())
        .ok_or_else(|| unsupported(headers, "published agent version"))?
        .to_owned();
    let tool_policy = ToolPolicy::resolve(&config, ToolSupport::TextOnly)
        .map_err(|field| unsupported(headers, field))?;
    let model = check_config(&config, input.model).map_err(|field| unsupported(headers, field))?;
    compose::validate_request_context(
        &config["requestContextSchema"],
        input.request_context,
        query,
    )
    .map_err(|issues| crate::units::stored_agents::invalid_issues(issues, headers))?;
    compose::resolve(
        pool,
        &mut config["instructions"],
        compose::Inputs {
            scope: caller,
            organization: scope.org_id(),
            project: scope.project_key(),
            body: input.request_context,
            query,
        },
    )
    .await
    .map_err(|source| match source {
        compose::Error::Storage(_) => internal(headers, &source),
        _ => error(StatusCode::BAD_REQUEST, headers, source.to_string()),
    })?;
    Ok(Agent {
        config,
        model,
        version,
        tool_policy,
    })
}

fn check_config(config: &Value, model_override: Option<&str>) -> Result<String, &'static str> {
    for field in [
        "modelList",
        "workflows",
        "agents",
        "integrationTools",
        "toolProviders",
        "inputProcessors",
        "outputProcessors",
        "scorers",
        "mcpClients",
        "workspace",
        "skills",
        "durable",
        "browser",
    ] {
        if !matches!(config.get(field), None | Some(Value::Null))
            && !empty_container(&config[field])
            && !(matches!(field, "browser" | "durable") && config[field] == false)
        {
            return Err(field);
        }
    }
    if !config["requestContextSchema"].is_null() && !config["requestContextSchema"].is_object() {
        return Err("requestContextSchema");
    }
    if !matches!(config["instructions"], Value::String(_) | Value::Array(_)) {
        return Err("configured instructions");
    }
    if !config["memory"].is_null() && !plain_memory(&config["memory"]) {
        return Err("supported inline agent memory is required");
    }
    let fields = config["model"].as_object().ok_or("configured model")?;
    if fields.len() != 2 {
        return Err("configured model");
    }
    let (Some(provider), Some(name)) = (fields["provider"].as_str(), fields["name"].as_str())
    else {
        return Err("configured model");
    };
    let configured = format!("{provider}/{name}");
    match model_override {
        None if valid_model(&configured) => Ok(configured),
        None => Err("configured model"),
        Some(model) if valid_model(model) => Ok(model.to_owned()),
        Some(_) => Err("model override"),
    }
}

/// `provider/model`. The model part may itself contain slashes, as router model
/// names do.
fn valid_model(model: &str) -> bool {
    model.split_once('/').is_some_and(|(provider, name)| {
        valid_model_id(provider) && name.split('/').all(valid_model_id)
    })
}

/// Scarlett Code answers here in text only: its tools need a controller session,
/// which one stateless request does not have.
pub(super) async fn registered(
    pool: &PgPool,
    selections: Option<&Selections>,
    scope: Option<&StoredScope>,
    id: &str,
    requested: Option<&str>,
    headers: &HeaderMap,
) -> Result<Agent, Response> {
    if id != CODE_AGENT {
        return Err(unsupported(headers, "configured agent tools or processors"));
    }
    let mut config = rendered_agent("agents", CODE_AGENT)
        .ok_or_else(|| unsupported(headers, "configured agent"))?;
    let model = match requested {
        Some(model) => Some(model.to_owned()),
        None => {
            let selected = Selections::generation(selections, scope, CODE_AGENT, &config, false)
                .await
                .map_err(|source| internal(headers, &source))?;
            match selected {
                Some(model) => Some(model),
                None => {
                    let (org, user) = scope.map_or(("local", "local"), |scope| {
                        (scope.org_id(), scope.user_id())
                    });
                    personal_models::get(pool, org, user)
                        .await
                        .map_err(|source| internal(headers, &source))?
                        .model_id
                }
            }
        }
    };
    let model = model
        .ok_or_else(|| {
            body_issue(
                headers,
                "model",
                "Scarlett Code has no default model. Send a model or choose one in Settings",
            )
        })
        .and_then(|model| {
            if valid_model(&model) {
                Ok(model)
            } else {
                Err(unsupported(headers, "model override"))
            }
        })?;
    config["tools"] = json!({});
    config["memory"] =
        json!({"type":"inline","config":{"options":{"lastMessages":false,"generateTitle":false}}});
    Ok(Agent {
        config,
        model,
        version: CODE_AGENT_VERSION.to_owned(),
        tool_policy: ToolPolicy::Unspecified,
    })
}
