//! Provider bodies and SSE decoding through rig-core's wires.
//!
//! An exchange is a list of speaker turns. The last turn is the prompt and the
//! earlier turns are the chat history before it. Each body is encoded by the
//! rig wire for its provider. The Anthropic body reuses the seams in
//! `turn_wire`; the Responses body restores the shapes the shipped original
//! sends that rig's encoder does not.

use std::borrow::Cow;

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::{Message as RigMessage, UserContent};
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
    /// The turn's content parts in order. A user turn sends each part as one
    /// text block of its message; a system or assistant turn is their concatenation.
    pub parts: &'a [&'a str],
}

impl Turn<'_> {
    fn text(&self) -> Cow<'_, str> {
        match self.parts {
            [only] => Cow::Borrowed(only),
            parts => Cow::Owned(parts.concat()),
        }
    }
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
    let system: Vec<Cow<'_, str>> = exchange
        .turns
        .iter()
        .filter(|turn| turn.speaker == Speaker::System)
        .map(Turn::text)
        .collect();
    let conversation: Vec<Turn<'_>> = exchange
        .turns
        .iter()
        .copied()
        .filter(|turn| turn.speaker != Speaker::System)
        .collect();
    let marks = Marks::new(exchange.turns);
    // Rig needs a prompt. A system-only exchange has no conversation, so its
    // system turns are the prompt; rig then encodes `messages: []` as the original does.
    let messages = if conversation.is_empty() {
        exchange.turns.iter().map(to_rig).collect()
    } else {
        merged_messages(&conversation, |turn| marks.message(turn), UserTurns::Join)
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
        marks.restore(body);
    })
}

/// The unary Anthropic Messages request for `exchange`, the body the original sends for a whole reply.
pub fn anthropic_unary(
    api_key: &str,
    exchange: &Exchange<'_>,
) -> Result<WireRequest, FactoryError> {
    anthropic_body(api_key, exchange, Mode::Unary)
}

/// The streamed Anthropic Messages request for `exchange`.
pub fn anthropic_stream(
    api_key: &str,
    exchange: &Exchange<'_>,
) -> Result<WireRequest, FactoryError> {
    anthropic_body(api_key, exchange, Mode::Streaming)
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
    let marks = Marks::new(exchange.turns);
    let messages = merged_messages(
        exchange.turns,
        |turn| marks.delimited(turn),
        UserTurns::Keep,
    );
    let request = completion_request(messages, exchange.max_tokens)?;
    encode_request(&wire, request, mode, |body| {
        restore_responses_items(body);
        marks.split_user_items(body);
    })
}

/// Decodes a Messages SSE reply into classified events.
pub fn decode_anthropic_sse(bytes: &[u8]) -> Vec<WireEvent<MessagesEvent>> {
    decode_sse(&MessagesDecoder::new(Quirks::anthropic()), bytes)
}

/// The typed payloads of a Messages SSE reply, in order. `None` when a recognized frame is
/// corrupt. Frames Rig does not model are skipped.
pub fn anthropic_stream_frames(bytes: &[u8]) -> Option<Vec<Value>> {
    decode_anthropic_sse(bytes)
        .into_iter()
        .filter_map(|event| match event {
            WireEvent::Known(event) => Some(Some(event.fields)),
            WireEvent::Unknown { .. } => None,
            WireEvent::Corrupt(_) => Some(None),
        })
        .collect()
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

/// How consecutive user turns are sent. Messages joins them, since its converter
/// merges them into one user message; Responses keeps each user turn apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UserTurns {
    Join,
    Keep,
}

/// The conversation with consecutive turns of one speaker combined, as the
/// shipped original sends. Rig sends each turn as its own message, so the merge
/// is ours.
fn merged_messages(
    turns: &[Turn<'_>],
    message: impl Fn(&Turn<'_>) -> RigMessage,
    user_turns: UserTurns,
) -> Vec<RigMessage> {
    let mut messages: Vec<RigMessage> = Vec::with_capacity(turns.len());
    for turn in turns {
        match (messages.last_mut(), message(turn)) {
            (Some(RigMessage::User { content }), RigMessage::User { content: more })
                if user_turns == UserTurns::Join =>
            {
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

/// Markers that keep rig's text intact. Rig drops a user text block whose
/// `trim()` is empty, and its Responses encoder sends each user part as its own
/// item. `tag` is a marker no turn's text contains.
struct Marks {
    tag: String,
}

impl Marks {
    fn new(turns: &[Turn<'_>]) -> Self {
        let mut n = 0_u64;
        let tag = loop {
            let tag = format!("\u{E000}{n}\u{E000}");
            if turns
                .iter()
                .all(|turn| turn.parts.iter().all(|part| !part.contains(tag.as_str())))
            {
                break tag;
            }
            n += 1;
        };
        Self { tag }
    }

    /// Messages sends a user turn as one message with a text block per part.
    /// A blank part gets the marker, so rig keeps it; `restore` strips it.
    fn message(&self, turn: &Turn<'_>) -> RigMessage {
        match turn.speaker {
            Speaker::User => RigMessage::User {
                content: turn
                    .parts
                    .iter()
                    .map(|part| UserContent::text(self.mark(part)))
                    .collect(),
            },
            _ => to_rig(turn),
        }
    }

    fn mark<'p>(&self, part: &'p str) -> Cow<'p, str> {
        if part.trim().is_empty() {
            Cow::Owned(format!("{}{part}", self.tag))
        } else {
            Cow::Borrowed(part)
        }
    }

    /// Responses sends a user turn as one message. Its parts go in one text,
    /// each behind the marker, so rig keeps the turn whole and never drops a blank
    /// part; `split_user_items` turns them back into parts.
    fn delimited(&self, turn: &Turn<'_>) -> RigMessage {
        match turn.speaker {
            Speaker::User => {
                let text: String = turn
                    .parts
                    .iter()
                    .map(|part| format!("{}{part}", self.tag))
                    .collect();
                RigMessage::User {
                    content: std::iter::once(UserContent::text(text)).collect(),
                }
            }
            _ => to_rig(turn),
        }
    }

    /// Strips the marker from user text in a conversation array (`messages`).
    /// Only user text can carry a marker, so the rest of the body, such as the
    /// model id or tool input, is left as it is.
    fn restore(&self, body: &mut Value) {
        let Some(items) = body.get_mut("messages").and_then(Value::as_array_mut) else {
            return;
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

    fn strip(&self, text: &mut String) {
        if text.starts_with(self.tag.as_str()) {
            text.drain(..self.tag.len());
        }
    }

    /// Each Responses user item holds one text: its parts, each behind the
    /// marker. Splits that text into one `input_text` block per part.
    fn split_user_items(&self, body: &mut Value) {
        let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
            return;
        };
        for item in items {
            if item.get("role").and_then(Value::as_str) != Some("user") {
                continue;
            }
            let Some(Value::Array(parts)) = item.get("content") else {
                continue;
            };
            let [part] = parts.as_slice() else {
                continue;
            };
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            let blocks: Vec<Value> = text
                .split(self.tag.as_str())
                .skip(1)
                .map(|piece| json!({"type": "input_text", "text": piece}))
                .collect();
            item["content"] = Value::Array(blocks);
        }
    }
}

fn to_rig(turn: &Turn<'_>) -> RigMessage {
    match turn.speaker {
        Speaker::System => RigMessage::System {
            content: turn.text().into_owned(),
        },
        Speaker::User => RigMessage::User {
            content: turn
                .parts
                .iter()
                .map(|part| UserContent::text(*part))
                .collect(),
        },
        Speaker::Assistant => RigMessage::assistant(turn.text()),
    }
}

/// Rig adds `type`, `id` and `status` to items. The original sends a plain
/// string for system and assistant content, and none of those three keys.
fn restore_responses_items(body: &mut Value) {
    let Some(input) = body.get_mut("input") else {
        return;
    };
    let Some(items) = input.as_array_mut() else {
        return;
    };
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

/// `@mastra/core`'s Claude `maxOutputTokens` capability table, matched in the same order.
pub fn anthropic_max_output_tokens(model_id: &str) -> Option<u64> {
    const LIMITS: &[(&[&str], u64)] = &[
        (
            &[
                "claude-sonnet-5-5",
                "claude-opus-5-5",
                "claude-haiku-5-5",
                "claude-opus-5",
                "claude-fable-5-1",
                "claude-fable-5",
                "claude-opus-4-8",
                "claude-opus-4-7",
                "claude-sonnet-5",
                "claude-sonnet-4-6",
                "claude-opus-4-6",
            ],
            128_000,
        ),
        (
            &["claude-sonnet-4-5", "claude-opus-4-5", "claude-haiku-4-5"],
            64_000,
        ),
        (&["claude-opus-4-1"], 32_000),
        (&["claude-sonnet-4-"], 64_000),
        (&["claude-opus-4-"], 32_000),
        (&["claude-3-haiku"], 4_096),
    ];
    LIMITS
        .iter()
        .find(|(needles, _)| needles.iter().any(|needle| model_id.contains(needle)))
        .map(|(_, limit)| *limit)
}
