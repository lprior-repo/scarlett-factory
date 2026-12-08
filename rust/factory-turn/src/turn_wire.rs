//! The provider request for one model step, and the reading of the answer.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::FactoryError;
use crate::provider::WireRequest;
use crate::turn_messages::{Message, Part, to_wire};
use crate::turn_tools::ToolSet;

pub const API_PATH: &str = "/v1/messages";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Sent whenever a request carries tools. Every captured tool scenario has it.
pub const TOOLS_BETA: &str = "structured-outputs-2025-11-13";

/// The model a turn calls. `api_key` is `None` when no key resolves.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelConfig {
    pub model: String,
    pub max_tokens: u64,
    pub instructions: Option<String>,
    pub api_key: Option<String>,
}

/// Builds the request for the next step: the prompt, then the messages so far.
pub fn build_request(
    config: &ModelConfig,
    api_key: &str,
    prompt: &str,
    history: &[Message],
    tools: &ToolSet,
) -> WireRequest {
    let mut body = json!({"model": config.model, "max_tokens": config.max_tokens});
    if let Some(instructions) = &config.instructions {
        body["system"] = json!([{"type": "text", "text": instructions}]);
    }
    let mut messages = vec![json!({"role": "user", "content": [{"type": "text", "text": prompt}]})];
    messages.extend(history.iter().map(to_wire));
    body["messages"] = Value::Array(messages);

    let mut headers = BTreeMap::new();
    headers.insert("anthropic-version".to_owned(), ANTHROPIC_VERSION.to_owned());
    headers.insert("content-type".to_owned(), "application/json".to_owned());
    headers.insert("x-api-key".to_owned(), api_key.to_owned());
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools.wire_definitions());
        body["tool_choice"] = json!({"type": "auto"});
        headers.insert("anthropic-beta".to_owned(), TOOLS_BETA.to_owned());
    }
    WireRequest {
        path: API_PATH.to_owned(),
        headers,
        body,
    }
}

/// Why the model stopped, as the provider reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
}

impl StopReason {
    /// The outcome's `finishReason` for this stop.
    pub fn finish_reason(self) -> &'static str {
        match self {
            StopReason::EndTurn => "stop",
            StopReason::ToolUse => "tool-calls",
        }
    }
}

/// One model step: its content in order, and why it stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelStep {
    pub parts: Vec<Part>,
    pub stop: StopReason,
}

/// Reads a successful provider body. Only `text` and `tool_use` blocks and the
/// `end_turn` and `tool_use` stops are ported; anything else is an error.
pub fn parse_step(body: &Value) -> Result<ModelStep, FactoryError> {
    let blocks = body["content"]
        .as_array()
        .ok_or_else(|| FactoryError::new("provider body has no content array"))?;
    let parts = blocks
        .iter()
        .map(parse_block)
        .collect::<Result<Vec<_>, _>>()?;
    let stop = match body["stop_reason"].as_str() {
        Some("end_turn") => StopReason::EndTurn,
        Some("tool_use") => StopReason::ToolUse,
        other => {
            return Err(FactoryError::new(format!(
                "unported stop_reason: {other:?}"
            )));
        }
    };
    Ok(ModelStep { parts, stop })
}

fn parse_block(block: &Value) -> Result<Part, FactoryError> {
    match block["type"].as_str() {
        Some("text") => Ok(Part::Text(
            block["text"].as_str().unwrap_or_default().to_owned(),
        )),
        Some("tool_use") => Ok(Part::ToolCall {
            id: block["id"].as_str().unwrap_or_default().to_owned(),
            name: block["name"].as_str().unwrap_or_default().to_owned(),
            input: block["input"].clone(),
        }),
        other => Err(FactoryError::new(format!(
            "unported content block: {other:?}"
        ))),
    }
}
