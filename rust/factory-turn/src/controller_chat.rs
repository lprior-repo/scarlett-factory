//! The chat-completions wire of one controller step: the request body the
//! controller sends, the provider reply shapes, and the stream chunk parser.
//! The HTTP client sits behind [`ChatProvider`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use crate::FactoryError;

/// Set when the user asks the running turn to stop. A stream checks it while
/// it waits for the next chunk.
pub type CancelFlag = Arc<AtomicBool>;

/// The request body for one step. Key order matches the original's request.
pub fn build_chat_request(model: &str, messages: &[Value], tools: &[Value]) -> Value {
    json!({
        "model": model,
        "messages": messages,
        "tools": tools,
        "tool_choice": "auto",
        "stream": true,
    })
}

/// What the provider answered to one request.
pub enum ChatReply {
    /// A 2xx stream: each item is one parsed `chat.completion.chunk`.
    Stream(Box<dyn Iterator<Item = Result<Value, FactoryError>>>),
    /// A non-2xx answer. `body` is the raw response text.
    Status {
        status: u16,
        url: String,
        headers: BTreeMap<String, String>,
        body: String,
    },
}

/// Sends one chat-completions request. An `Err` is a transport failure.
pub trait ChatProvider {
    fn stream(&self, body: &Value, cancel: &CancelFlag) -> Result<ChatReply, FactoryError>;
}

/// A tool call fragment carried by one chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCallDelta {
    pub index: u64,
    pub id: Option<String>,
    pub name: Option<String>,
    pub arguments: Option<String>,
}

/// What one chunk adds to the step.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChunkDelta {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCallDelta>,
    pub finish_reason: Option<String>,
}

/// Reads the first choice of one chunk.
pub fn parse_chunk(chunk: &Value) -> Result<ChunkDelta, FactoryError> {
    let choice = chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| FactoryError::new("chunk has no choices"))?;
    let delta = choice.get("delta").unwrap_or(&Value::Null);
    let text = delta
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut tool_calls = Vec::new();
    if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let index = call
                .get("index")
                .and_then(Value::as_u64)
                .ok_or_else(|| FactoryError::new("tool call delta has no index"))?;
            let function = call.get("function");
            tool_calls.push(ToolCallDelta {
                index,
                id: call.get("id").and_then(Value::as_str).map(str::to_owned),
                name: function
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                arguments: function
                    .and_then(|f| f.get("arguments"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            });
        }
    }
    let finish_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(ChunkDelta {
        text,
        tool_calls,
        finish_reason,
    })
}
