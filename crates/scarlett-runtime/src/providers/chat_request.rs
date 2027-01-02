use std::collections::HashMap;

use rig_core::completion::{CompletionRequest, ToolDefinition};
use rig_core::message::{
    AssistantContent, AssistantMessage, CallId, Message, ToolCall, ToolChoice, ToolFunction, ToolName,
};
use serde_json::json;

use crate::turn::FactoryError;

pub(super) fn rig_request(body: &serde_json::Value) -> Result<(CompletionRequest, &str), FactoryError> {
    let model = body
        .get("model")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| FactoryError::new("chat request has no model".to_owned()))?;
    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| FactoryError::new("chat request has no messages".to_owned()))?;
    let tools = body.get("tools").and_then(serde_json::Value::as_array);
    let mut request = CompletionRequest::new(Message::user(""));

    request.chat_history = rig_messages(messages)?;
    request.tools = rig_tools(tools)?;
    request.tool_choice = Some(ToolChoice::Auto);
    Ok((request, model))
}

pub(super) fn rig_messages(
    messages: &[serde_json::Value],
) -> Result<Vec<std::sync::Arc<Message>>, FactoryError> {
    let mut history = Vec::with_capacity(messages.len());
    let mut call_names: HashMap<String, ToolName> = HashMap::new();
    for message in messages {
        let role = message
            .get("role")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("chat message has no role".to_owned()))?;
        let converted = match role {
            "system" => Message::system(content_text(message)?),
            "user" => Message::user(content_text(message)?),
            "assistant" => {
                let mut parts = Vec::new();
                if let Some(text) = message.get("content").and_then(serde_json::Value::as_str)
                    && !text.is_empty()
                {
                    parts.push(AssistantContent::text(text));
                }
                if let Some(calls) = message
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_array)
                {
                    for call in calls {
                        let id = call
                            .get("id")
                            .and_then(serde_json::Value::as_str)
                            .filter(|id| !id.is_empty())
                            .ok_or_else(|| FactoryError::new("tool call has no id".to_owned()))?;
                        let function = call.get("function").ok_or_else(|| {
                            FactoryError::new("tool call has no function".to_owned())
                        })?;
                        let name = function
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| FactoryError::new("tool call has no name".to_owned()))?;
                        let name = ToolName::new(name).map_err(|_| {
                            FactoryError::new("tool call has an empty name".to_owned())
                        })?;
                        let arguments = function
                            .get("arguments")
                            .and_then(serde_json::Value::as_str)
                            .ok_or_else(|| {
                                FactoryError::new("tool call has no arguments".to_owned())
                            })?;
                        let arguments = serde_json::from_str(arguments).map_err(|_| {
                            FactoryError::new("tool call arguments are not valid JSON".to_owned())
                        })?;
                        parts.push(AssistantContent::ToolCall(ToolCall {
                            id: CallId::from_wire(id),
                            function: ToolFunction::new(name.clone(), arguments),
                            native: None,
                        }));
                        call_names.insert(id.to_owned(), name);
                    }
                }
                Message::Assistant(AssistantMessage::new(parts))
            }
            "tool" => {
                let id = message
                    .get("tool_call_id")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        FactoryError::new("tool message has no tool_call_id".to_owned())
                    })?;
                let name = call_names.get(id).cloned().ok_or_else(|| {
                    FactoryError::new(format!("tool message names unknown call {id}"))
                })?;
                let content = message
                    .get("content")
                    .map(content_value)
                    .unwrap_or_default();
                Message::tool_result(CallId::from_wire(id), name, content)
            }
            other => {
                return Err(FactoryError::new(format!("unsupported chat role: {other}")));
            }
        };
        history.push(std::sync::Arc::new(converted));
    }
    Ok(history)
}

fn content_text(message: &serde_json::Value) -> Result<String, FactoryError> {
    message
        .get("content")
        .map(content_value)
        .ok_or_else(|| FactoryError::new("chat message has no content".to_owned()))
}

fn content_value(content: &serde_json::Value) -> String {
    content
        .as_str()
        .map_or_else(|| content.to_string(), str::to_owned)
}

fn rig_tools(
    tools: Option<&Vec<serde_json::Value>>,
) -> Result<Vec<std::sync::Arc<ToolDefinition>>, FactoryError> {
    let Some(tools) = tools else {
        return Ok(Vec::new());
    };
    let mut definitions = Vec::with_capacity(tools.len());
    for tool in tools {
        let function = tool
            .get("function")
            .ok_or_else(|| FactoryError::new("tool has no function".to_owned()))?;
        let name = function
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FactoryError::new("tool has no name".to_owned()))?;
        let name = ToolName::new(name)
            .map_err(|_| FactoryError::new("tool has an empty name".to_owned()))?;
        let description = function
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let parameters = function
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        definitions.push(std::sync::Arc::new(ToolDefinition::new(
            name,
            description,
            parameters,
        )));
    }
    Ok(definitions)
}
