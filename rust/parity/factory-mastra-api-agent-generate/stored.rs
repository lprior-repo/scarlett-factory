use axum::http::{StatusCode, request::Parts};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::super::factory_mastra_api_responses::compose;
use super::super::factory_mastra_api_stored_agents::{
    models::Selections,
    resolve as resolve_version,
    tool_policy::{ToolPolicy, ToolSupport},
};

const UNSUPPORTED_FIELDS: [&str; 13] = [
    "workflows",
    "agents",
    "integrationTools",
    "toolProviders",
    "inputProcessors",
    "outputProcessors",
    "scorers",
    "requestContextSchema",
    "mcpClients",
    "workspace",
    "skills",
    "durable",
    "browser",
];

pub(super) struct StoredAgent {
    pub config: Value,
    pub model: String,
    pub tool_policy: ToolPolicy,
}

pub(super) enum StoredAgentError {
    Internal,
    NotFound,
    Unsupported(&'static str),
    Prompt(compose::Error),
}

pub(super) fn error_response(
    error: StoredAgentError,
    agent_id: &str,
    headers: &axum::http::HeaderMap,
) -> axum::response::Response {
    let body = match &error {
        StoredAgentError::Internal => json!({"error": "Internal Server Error"}),
        StoredAgentError::NotFound => {
            json!({"error": format!("Agent with id {agent_id} not found")})
        }
        StoredAgentError::Unsupported(field) => {
            json!({"error": format!("Unsupported native generation option: {field}")})
        }
        StoredAgentError::Prompt(source) => json!({"error":source.to_string()}),
    };
    super::super::native_json(
        match error {
            StoredAgentError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            StoredAgentError::NotFound => StatusCode::NOT_FOUND,
            StoredAgentError::Unsupported(_) => StatusCode::NOT_IMPLEMENTED,
            StoredAgentError::Prompt(_) => StatusCode::BAD_REQUEST,
        },
        body,
        headers,
    )
}

pub(super) struct Options<'a> {
    network: bool,
    model: Option<&'a str>,
    versions: Option<&'a Value>,
    selections: Option<&'a Selections>,
    prompt: Option<compose::Inputs<'a>>,
}

impl<'a> Options<'a> {
    pub(super) fn new(input: &'a Value, parts: &'a Parts, action: &str) -> Self {
        Self {
            network: action == "network",
            model: input.get("model").and_then(Value::as_str),
            versions: input.get("versions"),
            selections: parts
                .extensions
                .get::<std::sync::Arc<Selections>>()
                .map(AsRef::as_ref),
            prompt: matches!(action, "generate" | "network").then(|| compose::Inputs {
                scope: compose::scope(&parts.extensions),
                body: input.get("requestContext"),
                query: parts.uri.query(),
            }),
        }
    }
}

pub(super) async fn resolve(
    pool: &PgPool,
    agent_id: &str,
    caller: &str,
    options: Options<'_>,
) -> Result<StoredAgent, StoredAgentError> {
    let selector = options.versions.and_then(|v| v["agents"].get(agent_id));
    let version = selector.and_then(|s| s["versionId"].as_str());
    let status = selector
        .and_then(|s| s["status"].as_str())
        .or_else(|| options.versions.and_then(|v| v["defaultStatus"].as_str()));
    let pinned = version.is_some() || status.is_some();
    let mut config = resolve_version(pool, agent_id, status.unwrap_or("published"), version)
        .await
        .map_err(|source| {
            tracing::warn!(%source, "native stored agent generation resolution failed");
            StoredAgentError::Internal
        })?
        .filter(|config| {
            config["status"] == "published"
                && (!pinned
                    || config["authorId"].as_str() == Some(caller)
                    || (status != Some("draft")
                        && config["activeVersionId"] == config["resolvedVersionId"]))
                && visible(
                    config["authorId"].as_str(),
                    config["visibility"].as_str(),
                    caller,
                )
        })
        .ok_or(StoredAgentError::NotFound)?;
    config["resolvedVersionId"]
        .as_str()
        .filter(|version| !version.is_empty())
        .ok_or(StoredAgentError::Unsupported("published agent version"))?;
    if options.network {
        for field in ["agents", "workflows", "tools"] {
            let entries = &config[field];
            if !entries.is_null() && !entries.is_object() {
                return Err(StoredAgentError::Unsupported("primitive definitions"));
            }
            if entries
                .as_object()
                .is_some_and(|entries| !entries.is_empty())
                && config["authorId"].as_str() != Some(caller)
            {
                return Err(StoredAgentError::NotFound);
            }
        }
    }
    let tool_policy = ToolPolicy::resolve(&config, ToolSupport::NativeListings)
        .map_err(StoredAgentError::Unsupported)?;
    check_config(&config, options.prompt.is_some(), options.network)?;
    let model = Selections::generation(options.selections, agent_id, &config, pinned)
        .await
        .ok_or(StoredAgentError::Unsupported("configured model"))?;
    let (provider, _) = model
        .split_once('/')
        .filter(|(provider, id)| !provider.is_empty() && valid_model_id(id))
        .ok_or(StoredAgentError::Unsupported("configured model"))?;
    if let Some(requested) = options.model
        && !requested
            .split_once('/')
            .is_some_and(|(p, id)| p == provider && valid_model_id(id))
    {
        return Err(StoredAgentError::Unsupported("model override"));
    }
    if let Some(context) = options.prompt {
        compose::resolve(pool, &mut config["instructions"], context)
            .await
            .map_err(|error| match error {
                compose::Error::Storage(source) => {
                    tracing::warn!(%source, "native stored prompt block resolution failed");
                    StoredAgentError::Internal
                }
                source => StoredAgentError::Prompt(source),
            })?;
    }
    Ok(StoredAgent {
        config,
        model,
        tool_policy,
    })
}

pub(in crate::units) fn visible(
    author: Option<&str>,
    visibility: Option<&str>,
    caller: &str,
) -> bool {
    author == Some(caller) || visibility == Some("public")
}

fn check_config(
    config: &Value,
    compose_blocks: bool,
    network: bool,
) -> Result<(), StoredAgentError> {
    for field in UNSUPPORTED_FIELDS {
        if network && matches!(field, "agents" | "workflows") {
            continue;
        }
        if !matches!(config.get(field), None | Some(Value::Null))
            && !empty_container(&config[field])
            && !(matches!(field, "browser" | "durable") && config[field] == false)
        {
            return Err(StoredAgentError::Unsupported(field));
        }
    }
    if !(config["instructions"].is_string() || compose_blocks && config["instructions"].is_array())
    {
        return Err(StoredAgentError::Unsupported("configured instructions"));
    }
    if !config["memory"].is_null() && !plain_memory(&config["memory"]) {
        return Err(StoredAgentError::Unsupported(
            "supported inline agent memory is required",
        ));
    }
    if config["model"].as_object().is_some_and(|fields| {
        fields
            .keys()
            .any(|key| !matches!(key.as_str(), "provider" | "name"))
    }) {
        return Err(StoredAgentError::Unsupported("configured model"));
    }
    Ok(())
}

fn empty_container(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.is_empty())
        || value.as_array().is_some_and(|values| values.is_empty())
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 256
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

fn plain_memory(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let fields = match fields.get("type").and_then(Value::as_str) {
        Some("inline") if fields.len() == 2 => {
            match fields.get("config").and_then(Value::as_object) {
                Some(fields) => fields,
                None => return false,
            }
        }
        None => fields,
        _ => return false,
    };
    fields.iter().all(|(key, value)| match key.as_str() {
        "options" => value.as_object().is_some_and(|options| {
            options.iter().all(|(key, value)| match key.as_str() {
                "readOnly" | "generateTitle" | "semanticRecall" => value.as_bool() == Some(false),
                "lastMessages" => value.as_bool() == Some(false) || value.as_u64().is_some(),
                _ => false,
            })
        }),
        "vector" | "observationalMemory" => value.as_bool() == Some(false),
        _ => false,
    })
}
