//! Request bodies for one harness turn, one per provider wire.

use factory_turn::FactoryError;
use factory_turn::state_signal::signal_to_xml;
use factory_turn::turn_messages::{Message, Part, Role, ToolOutput};
use serde_json::{Value, json};

/// The provider wire a turn speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wire {
    Responses,
    Anthropic,
}

impl Wire {
    /// The request path of this wire.
    pub fn path(self) -> &'static str {
        match self {
            Self::Responses => "/v1/responses",
            Self::Anthropic => "/v1/messages",
        }
    }
}

/// The model a turn calls: its id, the provider the stored rows name, and its wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub provider: String,
    pub wire: Wire,
}

impl Model {
    pub fn new(id: impl Into<String>, provider: impl Into<String>, wire: Wire) -> Self {
        Self {
            id: id.into(),
            provider: provider.into(),
            wire,
        }
    }
}

pub fn responses() -> Model {
    Model::new("gpt-4o-mini", "openai", Wire::Responses)
}

pub fn anthropic() -> Model {
    Model::new("claude-haiku-5-5", "anthropic", Wire::Anthropic)
}

pub const SYSTEM_PROMPT: &str = "Be helpful";
/// Output cap of the Anthropic Messages request.
const ANTHROPIC_MAX_TOKENS: u64 = 128_000;
const BUILTIN_TOOLS: &str = include_str!("../data/builtin-tools.json");
const ANTHROPIC_TOOLS: &str = include_str!("../data/builtin-tools-anthropic.json");

/// Builds the body for a turn: the system prompt, the user text, then the transcript the turn
/// has so far. An empty transcript is a turn with no prior history.
pub fn turn_body(
    model: &Model,
    user_text: &str,
    history: &[Message],
) -> Result<Value, FactoryError> {
    match model.wire {
        Wire::Responses => {
            let tools = parse_tools(BUILTIN_TOOLS)?;
            let mut input = vec![
                json!({ "content": SYSTEM_PROMPT, "role": "system" }),
                json!({ "content": [{ "text": user_text, "type": "input_text" }], "role": "user" }),
            ];
            for message in history {
                responses_items(message, &mut input)?;
            }
            Ok(json!({
                "input": input,
                "model": model.id,
                "stream": true,
                "tool_choice": "auto",
                "tools": tools,
            }))
        }
        Wire::Anthropic => {
            let tools = parse_tools(ANTHROPIC_TOOLS)?;
            let mut messages = vec![json!({
                "content": [{ "text": user_text, "type": "text" }],
                "role": "user"
            })];
            for message in history {
                let next = anthropic_message(message)?;
                // Consecutive same-role messages are one message on the wire: a tool result
                // and the state signal after it share one user message.
                match messages.last_mut() {
                    Some(last) if last["role"] == next["role"] => {
                        if let (Some(into), Some(parts)) =
                            (last["content"].as_array_mut(), next["content"].as_array())
                        {
                            into.extend(parts.iter().cloned());
                        }
                    }
                    _ => messages.push(next),
                }
            }
            Ok(json!({
                "max_tokens": ANTHROPIC_MAX_TOKENS,
                "messages": messages,
                "model": model.id,
                "stream": true,
                "system": [{ "text": SYSTEM_PROMPT, "type": "text" }],
                "tool_choice": { "type": "auto" },
                "tools": tools,
            }))
        }
    }
}

/// The Responses input items of one transcript message. A refused call's output is its refusal text.
fn responses_items(message: &Message, input: &mut Vec<Value>) -> Result<(), FactoryError> {
    for part in &message.parts {
        match part {
            Part::Text(text) => input.push(match message.role {
                Role::Assistant => json!({
                    "content": [{ "text": text, "type": "output_text" }],
                    "role": "assistant"
                }),
                Role::User | Role::Tool => json!({
                    "content": [{ "text": text, "type": "input_text" }],
                    "role": "user"
                }),
            }),
            Part::Signal { signal, .. } => input.push(json!({
                "content": [{ "text": signal_to_xml(signal)?, "type": "input_text" }],
                "role": "user"
            })),
            Part::ToolCall {
                id,
                name,
                input: args,
            } => input.push(json!({
                "arguments": args.to_string(),
                "call_id": id,
                "name": name,
                "type": "function_call"
            })),
            Part::ToolResult { id, output, .. } => input.push(json!({
                "call_id": id,
                "output": tool_output_text(output),
                "type": "function_call_output"
            })),
        }
    }
    Ok(())
}

/// One Anthropic message of a transcript message.
fn anthropic_message(message: &Message) -> Result<Value, FactoryError> {
    let role = match message.role {
        Role::Assistant => "assistant",
        Role::User | Role::Tool => "user",
    };
    let content = message
        .parts
        .iter()
        .map(anthropic_part)
        .collect::<Result<Vec<Value>, FactoryError>>()?;
    Ok(json!({ "content": content, "role": role }))
}

fn anthropic_part(part: &Part) -> Result<Value, FactoryError> {
    Ok(match part {
        Part::Text(text) => json!({ "text": text, "type": "text" }),
        Part::Signal { signal, .. } => json!({ "text": signal_to_xml(signal)?, "type": "text" }),
        Part::ToolCall { id, name, input } => {
            json!({ "id": id, "input": input, "name": name, "type": "tool_use" })
        }
        Part::ToolResult { id, output, .. } => json!({
            "content": tool_output_text(output),
            "tool_use_id": id,
            "type": "tool_result"
        }),
    })
}

/// The text the model reads as a call's output.
fn tool_output_text(output: &ToolOutput) -> String {
    match output {
        ToolOutput::Json(value) => value.to_string(),
        ToolOutput::ErrorText(text) | ToolOutput::Denied(text) => text.clone(),
    }
}

/// Parses one embedded tool list.
fn parse_tools(json: &str) -> Result<Value, FactoryError> {
    serde_json::from_str(json).map_err(|error| FactoryError::new(error.to_string()))
}
