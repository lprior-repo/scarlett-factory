use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ToolPolicy, completion::invalid_request, memory, native_json, request, thread_metadata};

pub(super) struct Agent<'a> {
    pub id: &'a str,
    pub config: &'a Value,
    pub model: Option<&'a str>,
    pub tool_policy: ToolPolicy,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MessageListState<'a> {
    messages: &'a Value,
    instructions: Vec<std::borrow::Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<&'a Value>,
}

pub(super) fn respond(
    input: &Value,
    agent: Agent<'_>,
    run_id: &str,
    headers: &HeaderMap,
) -> Response {
    match prepare(input, agent, run_id, headers) {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(response) => response,
    }
}

fn prepare(
    input: &Value,
    agent: Agent<'_>,
    run_id: &str,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    super::super::agents::validate_agent_execution_value(input, false, headers)?;
    let conversation = conversation(input, agent.config, headers)?;
    let state = memory_state(input.get("memory"), &agent.config["memory"], headers)?;
    let explicit_model = input["model"].as_str();
    let (provider, model_id) = explicit_model
        .or(agent.model)
        .and_then(|model| model.split_once('/'))
        .filter(|(provider, id)| !provider.is_empty() && super::valid_model_id(id))
        .ok_or_else(|| invalid_request(headers, "model", "Expected a configured provider and model"))?;
    let (_, mut tools) = request::active_tool_definitions(input, agent.config, agent.tool_policy)
        .ok_or_else(|| super::unavailable(headers))?;
    for tool in &mut tools {
        if let Some(name) = tool["name"].as_str().map(str::to_owned) {
            if super::approval::needs_approval(agent.config, &name) {
                tool["requireApproval"] = json!(true);
            }
            if let Some(definition) = agent.config["tools"].as_object().and_then(|entries| {
                entries.values().find(|entry| entry["id"] == name)
            }) {
                for field in ["suspendSchema", "resumeSchema"] {
                    if let Some(schema) = definition.get(field) {
                        tool[field] = schema.clone();
                    }
                }
            }
        }
    }
    let message_id = Uuid::new_v4().to_string();
    let agent_name = match agent.config["name"].as_str() {
        Some(name) => name,
        None => agent.id,
    };
    let mut options: serde_json::Map<_, _> = [
        "activeTools",
        "maxSteps",
        "maxProcessorRetries",
        "modelSettings",
        "providerOptions",
        "requireToolApproval",
        "savePerStep",
        "structuredOutput",
        "tracingOptions",
        "versions",
        "toolCallConcurrency",
        "toolChoice",
    ]
    .into_iter()
    .filter_map(|key| input.get(key).map(|value| (key.to_owned(), value.clone())))
    .collect();
    if let Some(settings) = super::model_settings::resolved(input, agent.config) {
        options.insert("modelSettings".to_owned(), settings);
    }
    if super::approval::global_approval(agent.config) {
        options.insert("requireToolApproval".to_owned(), json!(true));
    }
    let mut prepared = json!({
        "runId": run_id,
        "agentId": agent.id,
        "agentName": agent_name,
        "messageId": message_id,
        "messages": conversation.messages,
        "messageListState": conversation,
        "state": state,
        "modelConfig": {"provider": provider, "modelId": model_id},
        "toolsMetadata": tools,
        "options": options,
    });
    prepared["requestContext"] = snapshot_context(input.get("requestContext"));
    for key in ["scorers", "returnScorerData"] {
        if let Some(value) = input.get(key) {
            prepared[key] = value.clone();
        }
    }
    if explicit_model.is_none() {
        let entries = model_list(agent.config);
        if !entries.is_empty() {
            prepared["modelList"] = Value::Array(entries);
        }
    }
    Ok(json!({"runId":run_id, "messageId":message_id, "workflowInput":prepared}))
}

pub(super) fn snapshot_context(context: Option<&Value>) -> Value {
    let mut entries = match context.and_then(Value::as_object) {
        Some(entries) => entries.clone(),
        None => serde_json::Map::new(),
    };
    entries.remove("scarlett__authToken");
    entries.insert("scarlett__scopes".to_owned(), json!([]));
    Value::Object(entries)
}

fn conversation<'a>(
    input: &'a Value,
    agent: &'a Value,
    headers: &HeaderMap,
) -> Result<MessageListState<'a>, Response> {
    if !matches!(request::parse_turns(input), request::Turns::Native(_)) {
        return Err(invalid_request(
            headers,
            "messages",
            "Expected a nonempty prompt or conversation",
        ));
    }
    let context = input.get("context");
    if let Some(Value::Array(messages)) = context
        && !messages.is_empty()
        && !matches!(request::parse_message_array(messages), request::Turns::Native(_))
    {
        return Err(invalid_request(headers, "context", "Expected context messages"));
    }
    let instructions = request::instructions(input, agent)
        .map_err(|_| invalid_request(headers, "instructions", "Expected system instructions"))?
        .into_iter()
        .map(|instruction| instruction.text)
        .collect();
    Ok(MessageListState { messages: &input["messages"], instructions, context })
}

fn memory_state(
    input: Option<&Value>,
    configured: &Value,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let mut state = json!({});
    if let Some(input) = input {
        let thread = &input["thread"];
        let metadata = thread_metadata::for_request(thread, headers)?;
        let id = thread
            .as_str()
            .or_else(|| thread["id"].as_str())
            .filter(|id| !id.is_empty() && !super::queue_reserved(id))
            .ok_or_else(|| invalid_request(headers, "memory.thread", "Expected a usable thread ID"))?;
        state["threadId"] = json!(id);
        if let Some(resource) = input["resource"].as_str() {
            if resource.is_empty() {
                return Err(invalid_request(headers, "memory.resource", "Expected a resource ID"));
            }
            state["resourceId"] = json!(resource);
        }
        if let Some(metadata) = metadata {
            state["threadMetadata"] = metadata;
        }
    }
    let input = match input {
        Some(input) => input,
        None => &Value::Null,
    };
    let mut options = serde_json::Map::new();
    if let Some(value) = memory::read_only_option(input, configured) {
        options.insert("readOnly".to_owned(), json!(value));
    }
    if let Some(value) = input.pointer("/options/lastMessages")
        .or_else(|| configured.pointer("/config/options/lastMessages"))
        .or_else(|| configured.pointer("/options/lastMessages"))
    {
        if value != false && value.as_u64().is_none() {
            return Err(invalid_request(
                headers,
                "memory.options.lastMessages",
                "Expected false or a nonnegative integer",
            ));
        }
        options.insert("lastMessages".to_owned(), value.clone());
    }
    if !options.is_empty() {
        state["memoryConfig"] = Value::Object(options);
    }
    Ok(state)
}

fn model_list(agent: &Value) -> Vec<Value> {
    agent["modelList"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| entry["enabled"] != false)
        .filter_map(|entry| {
            let model = entry.get("model").map_or(entry, |model| model);
            Some(json!({
                "id": entry["id"].as_str()?,
                "maxRetries": entry["maxRetries"],
                "config": {"provider":model["provider"].as_str()?, "modelId":model["modelId"].as_str()?},
            }))
        })
        .collect()
}
