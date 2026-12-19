use std::sync::LazyLock;

use rig_core::providers::anthropic::{
    streaming::{MessagesDecoder, MessagesEvent},
    wire::Quirks,
};
use rig_core::wire::{Decoder, WireEvent, WireFrame};
use serde_json::Value;

use crate::turn::{FactoryError, complete_text::anthropic_content};

pub fn classify(data: String) -> WireEvent<MessagesEvent> {
    static DECODER: LazyLock<MessagesDecoder> =
        LazyLock::new(|| MessagesDecoder::new(Quirks::anthropic()));
    DECODER.classify(WireFrame::Text(data))
}

#[derive(Default)]
pub struct Message {
    message: Value,
    text: String,
}

impl Message {
    pub fn text_len(&self) -> usize {
        self.text.len()
    }

    pub fn event(
        &mut self,
        mut event: Value,
        emit: impl FnOnce(&str),
    ) -> Result<Option<(Value, String)>, FactoryError> {
        match event["type"].as_str() {
            Some("message_start") if self.message.is_null() && event["message"].is_object() => {
                self.message = event["message"].take();
            }
            Some("content_block_delta") if self.message.is_object() => {
                if let Some(text) = event
                    .pointer("/delta/text")
                    .and_then(Value::as_str)
                    .filter(|t| !t.is_empty())
                {
                    self.text.push_str(text);
                    emit(text);
                }
            }
            Some("message_delta") if self.message.is_object() => {
                for key in ["stop_reason", "stop_sequence"] {
                    self.message[key] =
                        event["delta"].get_mut(key).map_or(Value::Null, Value::take);
                }
                if let Some(usage) = self.message.get_mut("usage").and_then(Value::as_object_mut) {
                    usage.insert(
                        "output_tokens".into(),
                        event
                            .pointer_mut("/usage/output_tokens")
                            .map_or(Value::Null, Value::take),
                    );
                }
            }
            Some("message_stop") if self.message.is_object() => {
                let text = if self.text.is_empty() {
                    anthropic_content(&self.message)
                } else {
                    std::mem::take(&mut self.text)
                };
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
