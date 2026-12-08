//! Reduces a streamed Anthropic Messages reply to the unary message body that
//! `turn_wire::parse_step` consumes. Each event is reported to a [`StepObserver`] as it is
//! framed. Text blocks are ported; a tool-use block or any other content is an error.

use rig_core::http_client::framing::SseFramer;
use serde_json::{Value, json};

use crate::FactoryError;
use crate::step_observer::StepObserver;

/// Accumulates a Messages SSE body fed in chunks of any size.
pub struct AnthropicStreamReducer {
    framer: SseFramer,
    message: Value,
    blocks: Vec<Value>,
    stopped: bool,
}

impl Default for AnthropicStreamReducer {
    fn default() -> Self {
        Self::new()
    }
}

impl AnthropicStreamReducer {
    pub fn new() -> Self {
        Self {
            framer: SseFramer::new(),
            message: json!({}),
            blocks: Vec::new(),
            stopped: false,
        }
    }

    /// Feeds one body chunk. Events in it are reported in order.
    pub fn push(&mut self, chunk: &[u8], observer: &impl StepObserver) -> Result<(), FactoryError> {
        let events: Vec<_> = self.framer.push(chunk).collect();
        for event in events {
            let event =
                event.map_err(|_| FactoryError::new("provider stream event is too large"))?;
            self.frame(&event.data, observer)?;
        }
        Ok(())
    }

    fn frame(&mut self, data: &str, observer: &impl StepObserver) -> Result<(), FactoryError> {
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            return Ok(());
        }
        let event: Value = serde_json::from_str(data).map_err(|error| {
            FactoryError::new(format!("provider stream event is not JSON: {error}"))
        })?;
        observer.event(&event);
        match event["type"].as_str() {
            Some("message_start") => self.start(&event["message"]),
            Some("content_block_start") => self.open_block(&event)?,
            Some("content_block_delta") => self.append(&event)?,
            Some("message_delta") => self.finish_message(&event),
            Some("message_stop") => self.stopped = true,
            Some("error") => {
                return Err(FactoryError::new(format!(
                    "provider stream error: {}",
                    event["error"]
                )));
            }
            _ => {}
        }
        Ok(())
    }

    fn start(&mut self, message: &Value) {
        self.message = message.clone();
        self.message["content"] = json!([]);
    }

    fn open_block(&mut self, event: &Value) -> Result<(), FactoryError> {
        let block = &event["content_block"];
        match block["type"].as_str() {
            Some("text") => {
                self.blocks.push(json!({"type": "text", "text": ""}));
                Ok(())
            }
            other => Err(FactoryError::new(format!(
                "unported content block: {other:?}"
            ))),
        }
    }

    fn append(&mut self, event: &Value) -> Result<(), FactoryError> {
        let delta = &event["delta"];
        if delta["type"].as_str() != Some("text_delta") {
            return Err(FactoryError::new(format!(
                "unported content delta: {:?}",
                delta["type"].as_str()
            )));
        }
        let index = event["index"].as_u64().unwrap_or(0) as usize;
        let text = delta["text"].as_str().unwrap_or_default();
        let block = self
            .blocks
            .get_mut(index)
            .ok_or_else(|| FactoryError::new("content delta names no open block"))?;
        let current = block["text"].as_str().unwrap_or_default().to_owned();
        block["text"] = json!(current + text);
        Ok(())
    }

    fn finish_message(&mut self, event: &Value) {
        self.message["stop_reason"] = event["delta"]["stop_reason"].clone();
        if let Some(output) = event["usage"]["output_tokens"].as_u64() {
            self.message["usage"]["output_tokens"] = json!(output);
        }
    }

    /// The reduced body: the message with its text blocks. A stream that ends before
    /// `message_stop` is reported to the observer as `stream.ended` and reduces without a stop
    /// reason, which `parse_step` rejects.
    pub fn finish(mut self, observer: &impl StepObserver) -> Value {
        if !self.stopped {
            observer.event(&json!({"type": "stream.ended"}));
        }
        self.message["content"] = Value::Array(self.blocks);
        self.message
    }
}
