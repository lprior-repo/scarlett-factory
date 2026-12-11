//! Responses API request body for one harness turn.

use serde_json::{Value, json};

pub const MODEL: &str = "gpt-4o-mini";
pub const PROVIDER: &str = "openai";
pub const SYSTEM_PROMPT: &str = "Be helpful";
const BUILTIN_TOOLS: &str = include_str!("../data/builtin-tools.json");

/// Builds the body for a turn with no prior history: system prompt, then the user text.
pub fn turn_body(user_text: &str) -> Result<Value, serde_json::Error> {
    let tools: Value = serde_json::from_str(BUILTIN_TOOLS)?;
    Ok(json!({
        "input": [
            { "content": SYSTEM_PROMPT, "role": "system" },
            { "content": [{ "text": user_text, "type": "input_text" }], "role": "user" }
        ],
        "model": MODEL,
        "stream": true,
        "tool_choice": "auto",
        "tools": tools,
    }))
}
