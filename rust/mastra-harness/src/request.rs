//! Request bodies for one harness turn, one per provider wire.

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: &'static str,
    pub provider: &'static str,
    pub wire: Wire,
}

pub const RESPONSES: Model = Model {
    id: "gpt-4o-mini",
    provider: "openai",
    wire: Wire::Responses,
};
pub const ANTHROPIC: Model = Model {
    id: "claude-haiku-5-5",
    provider: "anthropic",
    wire: Wire::Anthropic,
};

pub const SYSTEM_PROMPT: &str = "Be helpful";
/// Output cap of the Anthropic Messages request.
const ANTHROPIC_MAX_TOKENS: u64 = 128_000;
const BUILTIN_TOOLS: &str = include_str!("../data/builtin-tools.json");
const ANTHROPIC_TOOLS: &str = include_str!("../data/builtin-tools-anthropic.json");

/// Builds the body for a turn with no prior history: the system prompt, then the user text.
pub fn turn_body(model: &Model, user_text: &str) -> Result<Value, serde_json::Error> {
    match model.wire {
        Wire::Responses => {
            let tools: Value = serde_json::from_str(BUILTIN_TOOLS)?;
            Ok(json!({
                "input": [
                    { "content": SYSTEM_PROMPT, "role": "system" },
                    { "content": [{ "text": user_text, "type": "input_text" }], "role": "user" }
                ],
                "model": model.id,
                "stream": true,
                "tool_choice": "auto",
                "tools": tools,
            }))
        }
        Wire::Anthropic => {
            let tools: Value = serde_json::from_str(ANTHROPIC_TOOLS)?;
            Ok(json!({
                "max_tokens": ANTHROPIC_MAX_TOKENS,
                "messages": [
                    { "content": [{ "text": user_text, "type": "text" }], "role": "user" }
                ],
                "model": model.id,
                "stream": true,
                "system": [{ "text": SYSTEM_PROMPT, "type": "text" }],
                "tool_choice": { "type": "auto" },
                "tools": tools,
            }))
        }
    }
}
