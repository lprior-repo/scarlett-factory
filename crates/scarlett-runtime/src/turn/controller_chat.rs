use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use futures::Stream;
use serde_json::{Value, json};

use crate::turn::FactoryError;

pub type CancelFlag = Arc<AtomicBool>;
pub type TurnFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type ChatChunkStream =
    Pin<Box<dyn Stream<Item = Result<Value, FactoryError>> + Send + 'static>>;

pub enum AsyncChatReply {
    Stream(ChatChunkStream),
    Status {
        status: u16,
        url: String,
        headers: BTreeMap<String, String>,
        body: String,
    },
}

pub trait AsyncChatProvider: Send + Sync {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>>;
}

pub fn build_chat_request(model: &str, messages: &[Value], tools: &[Value]) -> Value {
    json!({
        "model": model,
        "messages": messages,
        "tools": tools,
        "tool_choice": "auto",
        "stream": true,
    })
}

pub enum ChatReply {
    Stream(Box<dyn Iterator<Item = Result<Value, FactoryError>>>),
    Status {
        status: u16,
        url: String,
        headers: BTreeMap<String, String>,
        body: String,
    },
}

pub trait ChatProvider {
    fn stream(&self, body: &Value, cancel: &CancelFlag) -> Result<ChatReply, FactoryError>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCallDelta {
    pub index: u64,
    pub id: Option<String>,
    pub name: Option<String>,
    pub arguments: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChunkDelta {
    pub text: Option<String>,
    pub tool_calls: Vec<ToolCallDelta>,
    pub finish_reason: Option<String>,
}

pub fn usage_report(chunk: &Value) -> Option<&Value> {
    let usage = chunk.get("usage").filter(|usage| usage.is_object())?;
    let choices = chunk.get("choices").and_then(Value::as_array);

    // Handle absent or empty choices (standard OpenAI usage-only tail chunks)
    match choices {
        None => return Some(usage),
        Some(choices) if choices.is_empty() => return Some(usage),
        _ => {}
    }

    // Single choice: apply quiet-choice check
    let choices = choices?;
    let [choice] = choices.as_slice() else {
        return None;
    };
    let quiet = choice
        .get("delta")
        .and_then(Value::as_object)
        .is_some_and(serde_json::Map::is_empty)
        && choice.get("finish_reason").is_none_or(Value::is_null);
    quiet.then_some(usage)
}

pub fn parse_chunk(chunk: &Value) -> Result<ChunkDelta, FactoryError> {
    // OpenAI-compatible providers end streams with a usage-only chunk whose
    // `choices` is empty. It carries no delta, so it must pass through instead
    // of failing the whole turn.
    let Some(choice) = chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Ok(ChunkDelta::default());
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usage_tail_chunk_without_choices_never_fails_the_stream() {
        let usage = json!({"total_tokens": 42});
        let tail = json!({
            "object": "chat.completion.chunk",
            "choices": [],
            "usage": usage,
        });
        assert_eq!(usage_report(&tail), Some(&usage));
        assert_eq!(
            parse_chunk(&tail).expect("a choiceless tail chunk must not fail the stream"),
            ChunkDelta::default()
        );
        let bare = json!({"object": "chat.completion.chunk"});
        assert_eq!(
            parse_chunk(&bare).expect("a chunk without choices must not fail the stream"),
            ChunkDelta::default()
        );
    }

    #[test]
    fn usage_report_handles_all_choice_patterns() {
        let usage = json!({"total_tokens": 42});

        // Absent choices -> Some(usage)
        let no_choices = json!({"usage": usage});
        assert_eq!(usage_report(&no_choices), Some(&usage));

        // Empty choices -> Some(usage)
        let empty_choices = json!({"choices": [], "usage": usage});
        assert_eq!(usage_report(&empty_choices), Some(&usage));

        // Quiet single-choice (empty delta, no finish_reason) -> Some(usage)
        let quiet_choice = json!({
            "choices": [{"delta": {}, "finish_reason": null}],
            "usage": usage,
        });
        assert_eq!(usage_report(&quiet_choice), Some(&usage));

        // Single choice with delta.content -> None
        let with_content = json!({
            "choices": [{"delta": {"content": "hi"}}],
            "usage": usage,
        });
        assert_eq!(usage_report(&with_content), None);

        // Single choice with finish_reason -> None
        let with_finish = json!({
            "choices": [{"delta": {}, "finish_reason": "stop"}],
            "usage": usage,
        });
        assert_eq!(usage_report(&with_finish), None);

        // Multiple choices -> None
        let multi_choice = json!({
            "choices": [{"delta": {}}, {"delta": {}}],
            "usage": usage,
        });
        assert_eq!(usage_report(&multi_choice), None);

        // No usage -> None
        let no_usage = json!({"choices": []});
        assert_eq!(usage_report(&no_usage), None);
    }
}
