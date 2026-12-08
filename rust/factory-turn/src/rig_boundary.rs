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
use serde_json::Value;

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

/// The Anthropic Messages body for `exchange`. Anthropic lifts every system
/// turn into its `system` array.
pub fn anthropic_body(
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
) -> Result<WireRequest, FactoryError> {
    let wire = anthropic_wire(api_key, false, exchange.model);
    let request = completion_request(exchange)?;
    encode_request(&wire, request, mode, |body| {
        restore_blank_prompt(body, exchange, "messages");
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
    let request = completion_request(exchange)?;
    encode_request(&wire, request, mode, |body| {
        restore_responses_items(body);
        restore_blank_prompt(body, exchange, "input");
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

fn completion_request(exchange: &Exchange<'_>) -> Result<CompletionRequest, FactoryError> {
    let (prompt, earlier) = exchange
        .turns
        .split_last()
        .ok_or_else(|| FactoryError::new("an exchange has at least one turn"))?;
    // Rig drops a blank user turn, and a Responses body with no input item is refused.
    // The encoder sees a stand-in and `restore_blank_prompt` puts the exact text back.
    let rig_prompt = if is_blank_user(prompt) {
        RigMessage::user(BLANK_PROMPT_STAND_IN)
    } else {
        to_rig(prompt)
    };
    Ok(CompletionRequest::new(rig_prompt)
        .messages(earlier.iter().map(to_rig))
        .max_tokens(exchange.max_tokens))
}

const BLANK_PROMPT_STAND_IN: &str = ".";

fn is_blank_user(turn: &Turn<'_>) -> bool {
    turn.speaker == Speaker::User && turn.text.trim().is_empty()
}

/// Writes a blank prompt's exact text into the last item under `key`, where rig's
/// encoder placed the stand-in. Rig's `messages()` keeps the prompt last.
fn restore_blank_prompt(body: &mut Value, exchange: &Exchange<'_>, key: &str) {
    let Some(prompt) = exchange.turns.last().filter(|turn| is_blank_user(turn)) else {
        return;
    };
    let part = body
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .and_then(|items| items.last_mut())
        .and_then(|item| item.get_mut("content"))
        .and_then(Value::as_array_mut)
        .and_then(|parts| parts.last_mut());
    if let Some(part) = part {
        part["text"] = Value::String(prompt.text.to_owned());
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

/// Rig sends system and assistant `content` as a list of typed parts, and adds
/// `type`, `id` and `status` to items. The original sends a plain string for
/// system and assistant content, and none of those three keys.
fn restore_responses_items(body: &mut Value) {
    let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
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
