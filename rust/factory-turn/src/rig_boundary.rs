//! Provider bodies and SSE decoding through rig-core's wires.
//!
//! An exchange is a list of speaker turns. The last turn is the prompt and the
//! earlier turns are the chat history before it. Each body is encoded by the
//! rig wire for its provider. The Anthropic body reuses the seams in
//! `turn_wire`; the Responses body restores the shapes the shipped original
//! sends that rig's encoder does not.

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::Message as RigMessage;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::streaming::{MessagesDecoder, MessagesEvent};
use rig_core::providers::anthropic::wire::Quirks;
use rig_core::providers::openai::OpenAIConfig;
use rig_core::providers::openai::responses_api::streaming::{ResponsesDecoder, ResponsesEvent};
use rig_core::providers::openai::responses_api::wire::Responses;
use rig_core::wire::{Decoder, Framing, Mode, WireEvent};
use serde_json::{Value, json};

use crate::FactoryError;
use crate::provider::WireRequest;
use crate::turn_wire::{anthropic_wire, encode_request};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    System,
    User,
    Assistant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn<'a> {
    pub speaker: Speaker,
    pub text: &'a str,
}

/// One model call: the model, its output cap if any, and the turns it sends.
#[derive(Clone, Copy, Debug)]
pub struct Exchange<'a> {
    pub model: &'a str,
    pub max_tokens: Option<u64>,
    pub turns: &'a [Turn<'a>],
}

/// The Anthropic Messages body for `exchange`. Anthropic takes system text only
/// in its top-level `system` array, so every system turn is lifted out in order
/// and the rest is the conversation. Rig merges the user turns a lifted system
/// turn leaves side by side.
pub fn anthropic_body(
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
) -> Result<WireRequest, FactoryError> {
    let wire = anthropic_wire(api_key, false, exchange.model);
    let system: Vec<&str> = exchange
        .turns
        .iter()
        .filter(|turn| turn.speaker == Speaker::System)
        .map(|turn| turn.text)
        .collect();
    let conversation: Vec<Turn<'_>> = exchange
        .turns
        .iter()
        .copied()
        .filter(|turn| turn.speaker != Speaker::System)
        .collect();
    let blanks = BlankUsers::new(exchange.turns);
    // Rig needs a prompt. A system-only exchange has no conversation, so its
    // system turns are the prompt; rig then encodes `messages: []` as the original does.
    let messages = if conversation.is_empty() {
        exchange.turns.iter().map(to_rig).collect()
    } else {
        merged_messages(&conversation, &blanks)
    };
    let request = completion_request(messages, exchange.max_tokens)?;
    encode_request(&wire, request, mode, |body| {
        if !system.is_empty() {
            body["system"] = Value::Array(
                system
                    .iter()
                    .map(|text| json!({"type": "text", "text": text}))
                    .collect(),
            );
        }
        blanks.restore(body);
    })
}

/// The OpenAI Responses body for `exchange`, with system turns as `system`
/// items in `input` and the original's `{role, content}` shapes.
pub fn responses_body(
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
) -> Result<WireRequest, FactoryError> {
    let wire = Responses::new(
        OpenAIConfig::new(api_key).with_system_instructions_as_messages(),
        exchange.model,
    );
    let blanks = BlankUsers::new(exchange.turns);
    let messages = merged_messages(exchange.turns, &blanks);
    let request = completion_request(messages, exchange.max_tokens)?;
    encode_request(&wire, request, mode, |body| {
        restore_responses_items(body);
        blanks.restore(body);
    })
}

/// Decodes a Messages SSE reply into classified events.
pub fn decode_anthropic_sse(bytes: &[u8]) -> Vec<WireEvent<MessagesEvent>> {
    decode_sse(&MessagesDecoder::new(Quirks::anthropic()), bytes)
}

/// Decodes a Responses SSE reply into classified events.
pub fn decode_responses_sse(bytes: &[u8]) -> Vec<WireEvent<ResponsesEvent>> {
    decode_sse(&ResponsesDecoder::new(), bytes)
}

fn decode_sse<'id, D: Decoder<'id, Completion>>(
    decoder: &D,
    bytes: &[u8],
) -> Vec<WireEvent<<D as Decoder<'id, Completion>>::Event>> {
    Framing::Sse
        .split(bytes)
        .into_iter()
        .map(|frame| decoder.classify(frame))
        .collect()
}

fn completion_request(
    mut messages: Vec<RigMessage>,
    max_tokens: Option<u64>,
) -> Result<CompletionRequest, FactoryError> {
    let prompt = messages
        .pop()
        .ok_or_else(|| FactoryError::new("an exchange has at least one turn"))?;
    Ok(CompletionRequest::new(prompt)
        .messages(messages)
        .max_tokens(max_tokens))
}

/// The conversation as Messages takes it: consecutive turns of one speaker
/// become one message with a text part per turn, as the shipped original sends.
/// Rig sends each turn as its own message, so the merge is ours.
fn merged_messages(turns: &[Turn<'_>], blanks: &BlankUsers) -> Vec<RigMessage> {
    let mut messages: Vec<RigMessage> = Vec::with_capacity(turns.len());
    for turn in turns {
        match (messages.last_mut(), blanks.message(turn)) {
            (Some(RigMessage::User { content }), RigMessage::User { content: more }) => {
                content.extend(more);
            }
            (Some(RigMessage::Assistant(previous)), RigMessage::Assistant(more)) => {
                previous.content.extend(more.content);
            }
            (_, next) => messages.push(next),
        }
    }
    messages
}

/// Rig drops a user text block whose `trim()` is empty, in any position. Each
/// blank user turn goes to rig prefixed with `tag`, a marker no turn's text
/// contains, so it is non-blank; `restore` strips the marker back off wherever
/// rig put the text.
struct BlankUsers {
    tag: String,
}

impl BlankUsers {
    fn new(turns: &[Turn<'_>]) -> Self {
        let mut n = 0_u64;
        let tag = loop {
            let tag = format!("\u{E000}{n}\u{E000}");
            if turns.iter().all(|turn| !turn.text.contains(tag.as_str())) {
                break tag;
            }
            n += 1;
        };
        Self { tag }
    }

    fn message(&self, turn: &Turn<'_>) -> RigMessage {
        match turn.speaker {
            Speaker::User if turn.text.trim().is_empty() => {
                RigMessage::user(format!("{}{}", self.tag, turn.text))
            }
            _ => to_rig(turn),
        }
    }

    /// Strips the marker from user text in a conversation array (`messages` or
    /// `input`). Only user text can carry a marker, so the rest of the body,
    /// such as the model id or tool input, is left as it is.
    fn restore(&self, body: &mut Value) {
        for key in ["messages", "input"] {
            let Some(items) = body.get_mut(key).and_then(Value::as_array_mut) else {
                continue;
            };
            for item in items {
                if item.get("role").and_then(Value::as_str) != Some("user") {
                    continue;
                }
                match item.get_mut("content") {
                    Some(Value::String(text)) => self.strip(text),
                    Some(Value::Array(parts)) => {
                        for part in parts {
                            if let Some(Value::String(text)) = part.get_mut("text") {
                                self.strip(text);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn strip(&self, text: &mut String) {
        if text.starts_with(self.tag.as_str()) {
            text.drain(..self.tag.len());
        }
    }
}

fn to_rig(turn: &Turn<'_>) -> RigMessage {
    match turn.speaker {
        Speaker::System => RigMessage::System {
            content: turn.text.to_owned(),
        },
        Speaker::User => RigMessage::user(turn.text),
        Speaker::Assistant => RigMessage::assistant(turn.text),
    }
}

/// Rig sends each user part as its own `message` item, and adds `type`, `id`
/// and `status` to items. The original sends one user item carrying every part
/// of consecutive user content, a plain string for system and assistant
/// content, and none of those three keys.
fn restore_responses_items(body: &mut Value) {
    let Some(input) = body.get_mut("input") else {
        return;
    };
    let Some(items) = input.as_array_mut() else {
        return;
    };
    *items = merge_user_items(std::mem::take(items));
    for item in items {
        let Some(object) = item.as_object_mut() else {
            continue;
        };
        object.remove("type");
        object.remove("id");
        object.remove("status");
        let plain = matches!(
            object.get("role").and_then(Value::as_str),
            Some("system" | "assistant")
        );
        if !plain {
            continue;
        }
        let text = object
            .get("content")
            .and_then(Value::as_array)
            .and_then(|parts| match parts.as_slice() {
                [part] => part.get("text").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            });
        if let Some(text) = text {
            object.insert("content".to_owned(), Value::String(text));
        }
    }
}

/// Joins each run of adjacent user `message` items into one item whose content
/// is every part of the run, in order.
fn merge_user_items(items: Vec<Value>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::with_capacity(items.len());
    for mut item in items {
        if is_user_message(&item) {
            if let Some(previous) = merged.last_mut() {
                if is_user_message(previous) {
                    if let (Some(into), Value::Array(more)) = (
                        previous.get_mut("content").and_then(Value::as_array_mut),
                        item["content"].take(),
                    ) {
                        into.extend(more);
                    }
                    continue;
                }
            }
        }
        merged.push(item);
    }
    merged
}

fn is_user_message(item: &Value) -> bool {
    item.get("type").and_then(Value::as_str) == Some("message")
        && item.get("role").and_then(Value::as_str) == Some("user")
        && item.get("content").is_some_and(Value::is_array)
}
