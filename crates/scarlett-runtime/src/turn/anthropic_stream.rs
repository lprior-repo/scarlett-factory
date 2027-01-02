use std::collections::BTreeMap;

use rig_core::providers::anthropic::{
    streaming::{MessagesDecoder, MessagesEvent},
    wire::Quirks,
};
use rig_core::wire::{Decoder, WireEvent, WireFrame};
use serde_json::Value;

use crate::turn::{FactoryError, complete_text::anthropic_content};

pub fn classify(data: String) -> WireEvent<MessagesEvent> {
    MessagesDecoder::new(Quirks::anthropic()).classify(WireFrame::Text(data))
}

/// Reassembles a Messages stream into a final message value.
///
/// Tracks content blocks, text/thinking/signature deltas, tool input JSON,
/// and usage counters. Enforces fail-closed validation on tool input JSON
/// (unlike rig-core's MessagesDocument which silently leaves `{}` on invalid JSON).
#[derive(Default)]
pub struct Message {
    message: Value,
    blocks: BTreeMap<usize, Value>,
    tool_json: BTreeMap<usize, String>,
    text_len: usize,
}

impl Message {
    pub fn text_len(&self) -> usize {
        self.text_len
    }

    pub fn event(
        &mut self,
        mut event: Value,
        emit: impl FnOnce(&str),
    ) -> Result<Option<(Value, String)>, FactoryError> {
        match event["type"].as_str() {
            Some("message_start") if self.message.is_null() && event["message"].is_object() => {
                self.message = event["message"].take();
                if let Some(content) = self.message["content"].as_array() {
                    // Deltas write into a block by key, which panics on
                    // anything but an object, so keep only objects.
                    self.blocks.extend(
                        content
                            .iter()
                            .enumerate()
                            .filter(|(_, block)| block.is_object())
                            .map(|(index, block)| (index, block.clone())),
                    );
                }
            }
            Some("content_block_start") if self.message.is_object() => {
                let Some(index) = block_index(&event) else {
                    return Err(FactoryError::new("invalid Anthropic stream"));
                };
                if let Some(block) = event.get_mut("content_block").filter(|v| v.is_object()) {
                    self.blocks.insert(index, block.take());
                }
            }
            Some("content_block_delta") if self.message.is_object() => {
                let Some(index) = block_index(&event) else {
                    return Err(FactoryError::new("invalid Anthropic stream"));
                };
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text_delta") | None => {
                        if let Some(text) = delta["text"].as_str().filter(|text| !text.is_empty()) {
                            let block = self
                                .blocks
                                .entry(index)
                                .or_insert_with(|| serde_json::json!({"type":"text", "text":""}));
                            append_string(block, "text", text);
                            self.text_len =
                                self.text_len.checked_add(text.len()).ok_or_else(|| {
                                    FactoryError::new("Anthropic text length overflow")
                                })?;
                            emit(text);
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(text) = delta["thinking"].as_str() {
                            let block = self.blocks.entry(index).or_insert_with(
                                || serde_json::json!({"type":"thinking", "thinking":""}),
                            );
                            append_string(block, "thinking", text);
                        }
                    }
                    Some("signature_delta") => {
                        if let Some(signature) = delta["signature"].as_str() {
                            let block = self.blocks.entry(index).or_insert_with(|| {
                                serde_json::json!({"type":"thinking", "thinking":"", "signature":""})
                            });
                            append_string(block, "signature", signature);
                        }
                    }
                    Some("input_json_delta") => {
                        if let Some(partial) = delta["partial_json"]
                            .as_str()
                            .filter(|part| !part.is_empty())
                        {
                            let block = self.blocks.entry(index).or_insert_with(
                                || serde_json::json!({"type":"tool_use", "input":{}}),
                            );
                            self.tool_json.entry(index).or_default().push_str(partial);
                            if block["input"].is_null() {
                                block["input"] = serde_json::json!({});
                            }
                        }
                    }
                    _ => {}
                }
            }
            Some("message_delta") if self.message.is_object() => {
                let mut delta = event.get_mut("delta").and_then(Value::as_object_mut);
                for key in ["stop_reason", "stop_sequence"] {
                    if let Some(value) = delta.as_deref_mut().and_then(|delta| delta.remove(key)) {
                        self.message[key] = value;
                    }
                }
                if let Some(update) = event.get_mut("usage").and_then(Value::as_object_mut) {
                    let update = std::mem::take(update);
                    let usage = self.message["usage"].as_object_mut();
                    if let Some(target) = usage {
                        target.extend(update);
                    } else {
                        self.message["usage"] = Value::Object(update);
                    }
                }
            }
            Some("message_stop") if self.message.is_object() => {
                // Fail-closed validation: validate all accumulated tool input JSON.
                for (index, partial) in std::mem::take(&mut self.tool_json) {
                    let input = serde_json::from_str(&partial).map_err(|error| {
                        FactoryError::new(format!("invalid Anthropic tool input JSON: {error}"))
                    })?;
                    if let Some(block) = self.blocks.get_mut(&index) {
                        block["input"] = input;
                    }
                }
                self.message["content"] = Value::Array(self.blocks.values().cloned().collect());
                self.message
                    .as_object_mut()
                    .map(|message| message.entry("stop_sequence").or_insert(Value::Null));
                let text = anthropic_content(&self.message);
                return Ok(Some((self.message.take(), text)));
            }
            Some("message_start" | "content_block_delta" | "message_stop" | "error") => {
                return Err(FactoryError::new("invalid Anthropic stream"));
            }
            _ => {}
        }
        Ok(None)
    }
}

fn block_index(event: &Value) -> Option<usize> {
    event
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| usize::try_from(index).ok())
}

fn append_string(block: &mut Value, key: &str, value: &str) {
    if let Some(Value::String(current)) = block.get_mut(key) {
        current.push_str(value);
    } else {
        block[key] = Value::String(value.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started() -> Message {
        let mut state = Message::default();
        state
            .event(
                serde_json::json!({"type": "message_start", "message": {"type": "message", "content": []}}),
                |_| {},
            )
            .unwrap();
        state
    }

    #[test]
    fn content_block_start_without_index_is_error_not_block_zero() {
        let mut state = started();
        assert!(state
            .event(
                serde_json::json!({"type": "content_block_start", "content_block": {"type": "text", "text": ""}}),
                |_| {},
            )
            .is_err());
    }

    #[test]
    fn content_block_delta_without_index_is_error_not_block_zero() {
        let mut state = started();
        assert!(state
            .event(
                serde_json::json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hi"}}),
                |_| {},
            )
            .is_err());
    }

    #[test]
    fn content_block_delta_with_string_index_is_error() {
        let mut state = started();
        assert!(state
            .event(
                serde_json::json!({"type": "content_block_delta", "index": "0", "delta": {"type": "text_delta", "text": "hi"}}),
                |_| {},
            )
            .is_err());
    }

    #[test]
    fn content_block_delta_with_negative_index_is_error() {
        let mut state = started();
        assert!(state
            .event(
                serde_json::json!({"type": "content_block_delta", "index": -1, "delta": {"type": "text_delta", "text": "hi"}}),
                |_| {},
            )
            .is_err());
    }
}
