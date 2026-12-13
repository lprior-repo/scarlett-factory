use std::borrow::Cow;

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::{Message as RigMessage, UserContent};
use rig_core::operation::Completion;
use rig_core::providers::anthropic::streaming::{MessagesDecoder, MessagesEvent};
use rig_core::providers::anthropic::wire::Quirks;
use rig_core::providers::openai::OpenAIConfig;
use rig_core::providers::openai::responses_api::streaming::{ResponsesDecoder, ResponsesEvent};
use rig_core::providers::openai::responses_api::wire::Responses;
use rig_core::providers::openai::wire::MISTRAL;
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

#[derive(Clone, Copy, Debug)]
pub struct Exchange<'a> {
    pub model: &'a str,
    pub max_tokens: Option<u64>,
    pub turns: &'a [Turn<'a>],
}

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

pub fn anthropic_unary(
    api_key: &str,
    exchange: &Exchange<'_>,
) -> Result<WireRequest, FactoryError> {
    anthropic_body(api_key, exchange, Mode::Unary)
}

pub fn anthropic_stream(
    api_key: &str,
    exchange: &Exchange<'_>,
) -> Result<WireRequest, FactoryError> {
    anthropic_body(api_key, exchange, Mode::Streaming)
}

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

pub fn mistral_body(
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
) -> Result<WireRequest, FactoryError> {
    let wire = OpenAIConfig::with_key(&MISTRAL, api_key).chat(exchange.model);
    let mut messages = merged_messages(exchange.turns, to_rig, UserTurns::Keep);
    messages.dedup_by(|next, previous| {
        if let (RigMessage::System { content: prior }, RigMessage::System { content }) =
            (previous, next)
        {
            prior.push_str("\n\n");
            prior.push_str(content);
            true
        } else {
            false
        }
    });
    let request = completion_request(messages, exchange.max_tokens)?;
    encode_request(&wire, request, mode, |body| {
        let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
            return;
        };
        for message in &mut *messages {
            if message["role"] == "system" && message["content"].is_array() {
                message["content"] = message["content"][0]["text"].take();
            } else if message["role"] == "user" && message["content"].is_string() {
                let text = message["content"].take();
                message["content"] = json!([{"type":"text","text":text}]);
            }
        }
        if let Some(last) = messages
            .last_mut()
            .filter(|message| message["role"] == "assistant")
        {
            last["prefix"] = true.into();
        }
    })
}

pub fn decode_anthropic_sse(bytes: &[u8]) -> Vec<WireEvent<MessagesEvent>> {
    decode_sse(&MessagesDecoder::new(Quirks::anthropic()), bytes)
}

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum UserTurns {
    Join,
    Keep,
}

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
        (&["claude-sonnet-4-", "claude-sonnet-4@"], 64_000),
        (&["claude-opus-4-", "claude-opus-4@"], 32_000),
        (&["claude-3-haiku"], 4_096),
    ];
    LIMITS
        .iter()
        .find(|(needles, _)| needles.iter().any(|needle| model_id.contains(needle)))
        .map(|(_, limit)| *limit)
}

#[cfg(test)]
mod mistral_tests {
    use super::*;

    #[test]
    fn captured_generate_and_stream_requests_match_mistral_wire() -> Result<(), FactoryError> {
        let fixture: Vec<Value> =
            serde_json::from_str(include_str!("../tests/fixtures/mistral_chat.json"))
                .map_err(|error| FactoryError::new(error.to_string()))?;
        let turns = [
            Turn {
                speaker: Speaker::System,
                parts: &["Be helpful"],
            },
            Turn {
                speaker: Speaker::User,
                parts: &["MARK-mistral"],
            },
        ];
        for captured in fixture {
            let body = &captured["body"];
            let exchange = Exchange {
                model: body["model"]
                    .as_str()
                    .ok_or_else(|| FactoryError::new("captured request has no model"))?,
                max_tokens: None,
                turns: &turns,
            };
            let mode = if body["stream"] == Value::Bool(true) {
                Mode::Streaming
            } else {
                Mode::Unary
            };
            let request = mistral_body("test-key", &exchange, mode)?;
            assert_eq!(request.path, captured["path"]);
            assert_eq!(request.body, *body);
            assert_eq!(request.headers["authorization"], "Bearer test-key");
        }
        Ok(())
    }
}
