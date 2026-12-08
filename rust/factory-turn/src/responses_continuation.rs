//! The OpenAI Responses follow-up request: the input items one prompt converts
//! to, and the tool list that goes with it. Shapes follow the shipped original's
//! `@ai-sdk/openai` Responses conversion with `store` on: assistant text and
//! reasoning are sent as `item_reference`s where the model can resolve them,
//! client tool calls inline, and tool outputs as `function_call_output` items.
//! The vectors in `tests/data/responses_continuation_vectors.jsonl` were
//! generated from the shipped converter itself.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::FactoryError;
use crate::provider::WireRequest;

/// The request facts the conversion depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversionOptions {
    /// Reasoning models only reference assistant text that follows a reasoning item.
    pub is_reasoning_model: bool,
    /// With a previous response id the server already holds the prior items, so
    /// reasoning items are not resent and complete parallel groups collapse.
    pub has_previous_response_id: bool,
}

/// The converted input items and the warnings for parts the original skips.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Converted {
    pub input: Vec<Value>,
    pub warnings: Vec<String>,
}

/// Converts a prompt (AI SDK v5 message shape) into Responses input items.
pub fn convert_prompt(
    prompt: &[Value],
    options: ConversionOptions,
) -> Result<Converted, FactoryError> {
    let mut converted = Converted::default();
    for message in prompt {
        match message["role"].as_str() {
            Some("user") => converted.input.push(user_message(message)?),
            Some("assistant") => assistant_message(message, options, &mut converted)?,
            Some(role) => {
                return Err(FactoryError::new(format!(
                    "unsupported prompt role for responses continuation: {role}"
                )));
            }
            None => return Err(FactoryError::new("prompt message has no role")),
        }
    }
    Ok(converted)
}

/// Appends converted items to the request's `input` array.
pub fn append_input(request: &mut WireRequest, items: Vec<Value>) -> Result<(), FactoryError> {
    let input = request
        .body
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| FactoryError::new("responses request has no input array"))?;
    input.extend(items);
    Ok(())
}

fn user_message(message: &Value) -> Result<Value, FactoryError> {
    let parts = parts_of(message)?
        .iter()
        .map(|part| {
            if part["type"].as_str() != Some("text") {
                return Err(unsupported_part("user", part));
            }
            let mut item = Map::new();
            item.insert("type".to_owned(), json!("input_text"));
            item.insert("text".to_owned(), part["text"].clone());
            insert_breakpoint(&mut item, breakpoint(&part["providerOptions"]));
            Ok(Value::Object(item))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "role": "user", "content": parts }))
}

fn assistant_message(
    message: &Value,
    options: ConversionOptions,
    converted: &mut Converted,
) -> Result<(), FactoryError> {
    let mut has_preceding_reasoning = false;
    let mut referenced_reasoning = HashSet::new();
    for part in parts_of(message)? {
        match part["type"].as_str() {
            Some("text") => {
                let openai = &part["providerOptions"]["openai"];
                let item_id = openai["itemId"].as_str();
                let can_reference =
                    item_id.is_some() && (!options.is_reasoning_model || has_preceding_reasoning);
                if let (true, Some(id)) = (can_reference, item_id) {
                    converted
                        .input
                        .push(json!({ "type": "item_reference", "id": id }));
                    continue;
                }
                let mut item = Map::new();
                item.insert("role".to_owned(), json!("assistant"));
                item.insert(
                    "content".to_owned(),
                    json!([{ "type": "output_text", "text": part["text"] }]),
                );
                if let Some(phase) = openai.get("phase").filter(|phase| !phase.is_null()) {
                    item.insert("phase".to_owned(), phase.clone());
                }
                converted.input.push(Value::Object(item));
            }
            Some("reasoning") => {
                has_preceding_reasoning = true;
                reasoning_part(part, options, &mut referenced_reasoning, converted);
            }
            _ => return Err(unsupported_part("assistant", part)),
        }
    }
    Ok(())
}

fn reasoning_part(
    part: &Value,
    options: ConversionOptions,
    referenced: &mut HashSet<String>,
    converted: &mut Converted,
) {
    let openai = &part["providerOptions"]["openai"];
    if let Some(id) = openai["itemId"].as_str() {
        if !options.has_previous_response_id && referenced.insert(id.to_owned()) {
            converted
                .input
                .push(json!({ "type": "item_reference", "id": id }));
        }
        return;
    }
    match openai["reasoningEncryptedContent"].as_str() {
        Some(encrypted) => {
            let text = part["text"].as_str().unwrap_or_default();
            let summary = if text.is_empty() {
                Vec::new()
            } else {
                vec![json!({ "type": "summary_text", "text": text })]
            };
            converted.input.push(json!({
                "type": "reasoning",
                "encrypted_content": encrypted,
                "summary": summary,
            }));
        }
        None => converted.warnings.push(format!(
            "Non-OpenAI reasoning parts are not supported. Skipping reasoning part: {part}."
        )),
    }
}

fn parts_of(message: &Value) -> Result<&[Value], FactoryError> {
    message["content"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| FactoryError::new("prompt message has no content array"))
}

fn unsupported_part(role: &str, part: &Value) -> FactoryError {
    FactoryError::new(format!(
        "unsupported {role} part for responses continuation: {}",
        part["type"].as_str().unwrap_or("untyped")
    ))
}

/// The `promptCacheBreakpoint` the part's `openai` options carry, if any.
fn breakpoint(provider_options: &Value) -> Option<&Value> {
    let breakpoint = &provider_options["openai"]["promptCacheBreakpoint"];
    (!breakpoint.is_null()).then_some(breakpoint)
}

fn insert_breakpoint(item: &mut Map<String, Value>, breakpoint: Option<&Value>) {
    if let Some(breakpoint) = breakpoint {
        item.insert("prompt_cache_breakpoint".to_owned(), breakpoint.clone());
    }
}

/// Sets the request's tools to `tools`, each built by [`function_tool`], with
/// `tool_choice` auto. An empty list removes both keys, as the original does.
pub fn set_tools(request: &mut WireRequest, tools: Vec<Value>) -> Result<(), FactoryError> {
    let body = request
        .body
        .as_object_mut()
        .ok_or_else(|| FactoryError::new("responses request body is not an object"))?;
    if tools.is_empty() {
        body.remove("tools");
        body.remove("tool_choice");
    } else {
        body.insert("tool_choice".to_owned(), json!("auto"));
        body.insert("tools".to_owned(), Value::Array(tools));
    }
    Ok(())
}

/// One Responses function tool, in the shape the original sends with
/// `strict: false`: the schema goes through as given.
pub fn function_tool(name: &str, description: &str, parameters: &Value) -> Value {
    let mut tool = Map::new();
    tool.insert("type".to_owned(), json!("function"));
    tool.insert("name".to_owned(), json!(name));
    tool.insert("description".to_owned(), json!(description));
    tool.insert("parameters".to_owned(), parameters.clone());
    tool.insert("strict".to_owned(), json!(false));
    Value::Object(tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({
                "model": "gpt-4o-mini",
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
                "stream": true,
            }),
        }
    }

    #[test]
    fn tools_set_tool_choice_auto_and_empty_removes_both() -> Result<(), FactoryError> {
        let mut request = request();
        let tool = function_tool("task_check", "Check", &json!({ "type": "object" }));

        set_tools(&mut request, vec![tool.clone()])?;
        assert_eq!(request.body["tool_choice"], json!("auto"));
        assert_eq!(request.body["tools"], json!([tool]));

        set_tools(&mut request, Vec::new())?;
        assert!(request.body.get("tools").is_none());
        assert!(request.body.get("tool_choice").is_none());
        Ok(())
    }
}
