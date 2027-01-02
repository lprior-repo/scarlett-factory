use std::collections::BTreeMap;

use rig_core::providers::anthropic::{
    streaming::{MessagesDecoder, MessagesEvent},
    wire::Quirks,
};
use rig_core::wire::{Decoder, WireEvent, WireFrame};
use serde_json::Value;

use crate::turn::{FactoryError, provider_reply::anthropic_content};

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
        match event.get("type").and_then(Value::as_str) {
            Some("message_start")
                if self.message.is_null() && event.get("message").is_some_and(Value::is_object) =>
            {
                self.start_message(&mut event);
            }
            Some("content_block_start") if self.message.is_object() => {
                self.start_block(&mut event)?;
            }
            Some("content_block_delta") if self.message.is_object() => {
                self.apply_delta(&mut event, emit)?;
            }
            Some("message_delta") if self.message.is_object() => {
                self.apply_message_delta(&mut event);
            }
            Some("message_stop") if self.message.is_object() => {
                return self.finish_message();
            }
            Some("message_start" | "content_block_delta" | "message_stop" | "error") => {
                return Err(FactoryError::new("invalid Anthropic stream"));
            }
            _ => {}
        }
        Ok(None)
    }

    fn start_message(&mut self, event: &mut Value) {
        let Some(message) = event.get_mut("message").filter(|value| value.is_object()) else {
            return;
        };
        self.message = message.take();
        let Some(content) = self
            .message
            .get_mut("content")
            .and_then(Value::as_array_mut)
        else {
            return;
        };
        self.blocks.extend(
            std::mem::take(content)
                .into_iter()
                .enumerate()
                .filter(|(_, block)| block.is_object()),
        );
    }

    fn start_block(&mut self, event: &mut Value) -> Result<(), FactoryError> {
        let Some(index) = block_index(event) else {
            return Err(FactoryError::new("invalid Anthropic stream"));
        };
        if let Some(block) = event
            .get_mut("content_block")
            .filter(|value| value.is_object())
        {
            self.blocks.insert(index, block.take());
        }
        Ok(())
    }

    fn apply_delta(
        &mut self,
        event: &mut Value,
        emit: impl FnOnce(&str),
    ) -> Result<(), FactoryError> {
        let Some(index) = block_index(event) else {
            return Err(FactoryError::new("invalid Anthropic stream"));
        };
        let mut delta = match event.get_mut("delta") {
            Some(delta) => delta.take(),
            None => Value::Null,
        };
        match delta_kind(&delta) {
            DeltaKind::Text => self.append_text(index, &mut delta, emit)?,
            DeltaKind::Thinking => self.append_thinking(index, &mut delta),
            DeltaKind::Signature => self.append_signature(index, &mut delta),
            DeltaKind::InputJson => self.append_input_json(index, &mut delta),
            DeltaKind::Other => {}
        }
        Ok(())
    }

    fn append_text(
        &mut self,
        index: usize,
        delta: &mut Value,
        emit: impl FnOnce(&str),
    ) -> Result<(), FactoryError> {
        let Some(text) = take_string(delta, "text").filter(|text| !text.is_empty()) else {
            return Ok(());
        };
        let block = self
            .blocks
            .entry(index)
            .or_insert_with(|| serde_json::json!({"type":"text", "text":""}));
        let previous_len = block
            .get("text")
            .and_then(Value::as_str)
            .map_or(0, str::len);
        let appended_len = text.len();
        append_string(block, "text", text);
        self.text_len = self
            .text_len
            .checked_add(appended_len)
            .ok_or_else(|| FactoryError::new("Anthropic text length overflow"))?;
        if let Some(text) = block
            .get("text")
            .and_then(Value::as_str)
            .and_then(|text| text.get(previous_len..))
        {
            emit(text);
        }
        Ok(())
    }

    fn append_thinking(&mut self, index: usize, delta: &mut Value) {
        let Some(text) = take_string(delta, "thinking") else {
            return;
        };
        let block = self
            .blocks
            .entry(index)
            .or_insert_with(|| serde_json::json!({"type":"thinking", "thinking":""}));
        append_string(block, "thinking", text);
    }

    fn append_signature(&mut self, index: usize, delta: &mut Value) {
        let Some(signature) = take_string(delta, "signature") else {
            return;
        };
        let block = self.blocks.entry(index).or_insert_with(
            || serde_json::json!({"type":"thinking", "thinking":"", "signature":""}),
        );
        append_string(block, "signature", signature);
    }

    fn append_input_json(&mut self, index: usize, delta: &mut Value) {
        let Some(partial) = take_string(delta, "partial_json").filter(|part| !part.is_empty())
        else {
            return;
        };
        let block = self
            .blocks
            .entry(index)
            .or_insert_with(|| serde_json::json!({"type":"tool_use", "input":{}}));
        self.tool_json.entry(index).or_default().push_str(&partial);
        if block.get("input").is_none_or(Value::is_null) {
            set_field(block, "input", serde_json::json!({}));
        }
    }

    fn apply_message_delta(&mut self, event: &mut Value) {
        let mut delta = event.get_mut("delta").and_then(Value::as_object_mut);
        for key in ["stop_reason", "stop_sequence"] {
            if let Some(value) = delta.as_deref_mut().and_then(|delta| delta.remove(key)) {
                set_field(&mut self.message, key, value);
            }
        }
        if let Some(update) = event.get_mut("usage").and_then(Value::as_object_mut) {
            let update = std::mem::take(update);
            match self.message.get_mut("usage").and_then(Value::as_object_mut) {
                Some(target) => target.extend(update),
                None => set_field(&mut self.message, "usage", Value::Object(update)),
            }
        }
    }

    fn finish_message(&mut self) -> Result<Option<(Value, String)>, FactoryError> {
        for (index, partial) in std::mem::take(&mut self.tool_json) {
            let input = serde_json::from_str(&partial).map_err(|error| {
                FactoryError::new(format!("invalid Anthropic tool input JSON: {error}"))
            })?;
            if let Some(block) = self.blocks.get_mut(&index) {
                set_field(block, "input", input);
            }
        }
        let content = self.blocks.values().cloned().collect();
        set_field(&mut self.message, "content", Value::Array(content));
        if let Some(message) = self.message.as_object_mut() {
            message.entry("stop_sequence").or_insert(Value::Null);
        }
        let text = anthropic_content(&self.message);
        Ok(Some((self.message.take(), text)))
    }
}

#[derive(Clone, Copy)]
enum DeltaKind {
    Text,
    Thinking,
    Signature,
    InputJson,
    Other,
}

fn delta_kind(delta: &Value) -> DeltaKind {
    match delta.get("type").and_then(Value::as_str) {
        Some("text_delta") | None => DeltaKind::Text,
        Some("thinking_delta") => DeltaKind::Thinking,
        Some("signature_delta") => DeltaKind::Signature,
        Some("input_json_delta") => DeltaKind::InputJson,
        Some(_) => DeltaKind::Other,
    }
}

fn take_string(value: &mut Value, key: &str) -> Option<String> {
    match value.get_mut(key).map(Value::take) {
        Some(Value::String(text)) => Some(text),
        _ => None,
    }
}

fn set_field(value: &mut Value, key: &str, new_value: Value) {
    if let Some(object) = value.as_object_mut() {
        *object.entry(key).or_insert(Value::Null) = new_value;
    }
}

fn block_index(event: &Value) -> Option<usize> {
    let index = event.get("index")?.as_u64()?;
    match usize::try_from(index) {
        Ok(index) => Some(index),
        Err(_) => None,
    }
}

fn append_string(block: &mut Value, key: &str, value: String) {
    if let Some(Value::String(current)) = block.get_mut(key) {
        current.push_str(&value);
    } else if let Some(object) = block.as_object_mut() {
        *object.entry(key).or_insert(Value::Null) = Value::String(value);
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
