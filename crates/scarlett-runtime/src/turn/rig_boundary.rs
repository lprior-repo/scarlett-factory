use std::borrow::Cow;

use rig_core::catalog::Catalog;
use rig_core::completion::CompletionRequest;
use rig_core::completion::message::{Message as RigMessage, UserContent};
use rig_core::operation::Completion;
use rig_core::providers::anthropic::streaming::{MessagesDecoder, MessagesEvent};
use rig_core::providers::anthropic::wire::Quirks;
use rig_core::providers::openai::OpenAIConfig;
use rig_core::providers::openai::responses_api::streaming::{ResponsesDecoder, ResponsesEvent};
use rig_core::providers::openai::responses_api::wire::Responses;
use rig_core::providers::openai::wire::{self as chat, Dialect};
use rig_core::providers::registry::{Format, ProviderId};
use rig_core::wire::{Decoder, Framing, Mode, WireEvent};
use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;
use crate::turn::turn_wire::{anthropic_wire, encode_request};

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
    anthropic_with_media(api_key, exchange, mode, std::iter::empty())
}

pub fn anthropic_with_media(
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
    mut media: impl Iterator<Item = Option<UserContent>>,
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
        merged_messages(
            &conversation,
            |turn| marks.message(turn, &mut media),
            UserTurns::Join,
        )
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
    responses_with_media(api_key, exchange, mode, std::iter::empty())
}

pub fn responses_with_media(
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
    mut media: impl Iterator<Item = Option<UserContent>>,
) -> Result<WireRequest, FactoryError> {
    let wire = Responses::new(
        OpenAIConfig::new(api_key).with_system_instructions_as_messages(),
        exchange.model,
    );
    let marks = Marks::new(exchange.turns);
    let messages = merged_messages(
        exchange.turns,
        |turn| marks.message(turn, &mut media),
        UserTurns::Keep,
    );
    let request = completion_request(messages, exchange.max_tokens)?;
    encode_request(&wire, request, mode, |body| {
        restore_responses_items(body);
        marks.group_user_items(body, exchange.turns);
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatProvider {
    Mistral,
    DeepSeek,
    Groq,
    Cerebras,
    DeepInfra,
    Together,
    OpenRouter,
    /// An OpenAI-compatible endpoint saved by a user. It has no built-in id, so
    /// `from_id` never returns it.
    Custom,
}

impl ChatProvider {
    pub fn from_id(id: &str) -> Option<Self> {
        [
            Self::Mistral,
            Self::DeepSeek,
            Self::Groq,
            Self::Cerebras,
            Self::DeepInfra,
            Self::Together,
            Self::OpenRouter,
        ]
        .into_iter()
        .find(|p| p.name() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Mistral => "mistral",
            Self::DeepSeek => "deepseek",
            Self::Groq => "groq",
            Self::Cerebras => "cerebras",
            Self::DeepInfra => "deepinfra",
            Self::Together => "togetherai",
            Self::OpenRouter => "openrouter",
            Self::Custom => "custom",
        }
    }

    fn dialect(self) -> &'static Dialect {
        match self {
            Self::Mistral => &chat::MISTRAL,
            Self::DeepSeek => &chat::DEEPSEEK,
            Self::Groq => &chat::GROQ,
            Self::Together => &chat::TOGETHER,
            Self::OpenRouter => &chat::OPENROUTER,
            Self::Cerebras | Self::DeepInfra | Self::Custom => &chat::OPENAI,
        }
    }
}

pub fn chat_body(
    provider: ChatProvider,
    api_key: &str,
    exchange: &Exchange<'_>,
    mode: Mode,
) -> Result<WireRequest, FactoryError> {
    let wire = OpenAIConfig::with_key(provider.dialect(), api_key).chat(exchange.model);
    let mut messages = merged_messages(exchange.turns, to_rig, UserTurns::Keep);
    messages.dedup_by(|next, previous| {
        if provider != ChatProvider::OpenRouter
            && let (RigMessage::System { content: prior }, RigMessage::System { content }) =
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
    let mut request = encode_request(&wire, request, mode, |body| {
        if provider != ChatProvider::Mistral {
            if mode == Mode::Streaming
                && matches!(
                    provider,
                    ChatProvider::DeepSeek | ChatProvider::Together | ChatProvider::Custom
                )
            {
                body["stream_options"] = json!({"include_usage":true});
            } else if let Some(fields) = body.as_object_mut() {
                fields.shift_remove("stream_options");
            }
        }
        let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
            return;
        };
        for message in &mut *messages {
            match (provider, message["role"].as_str()) {
                (ChatProvider::DeepSeek, Some("assistant"))
                    if message["reasoning_content"] == "" =>
                {
                    if let Some(fields) = message.as_object_mut() {
                        fields.shift_remove("reasoning_content");
                    }
                }
                (ChatProvider::OpenRouter, Some("system"))
                | (ChatProvider::Mistral, Some("user")) => {
                    if message["content"].is_string() {
                        let text = message["content"].take();
                        message["content"] = json!([{"type":"text","text":text}]);
                    }
                }
                (ChatProvider::DeepSeek, Some("user")) | (_, Some("system")) => {
                    if let Some(parts) = message["content"].as_array() {
                        message["content"] = parts
                            .iter()
                            .filter_map(|part| part["text"].as_str())
                            .collect::<String>()
                            .into();
                    }
                }
                _ => {}
            }
        }
        if provider == ChatProvider::Mistral
            && let Some(last) = messages
                .last_mut()
                .filter(|message| message["role"] == "assistant")
        {
            last["prefix"] = true.into();
        }
    })?;
    request.path = match provider {
        ChatProvider::DeepInfra => "/v1/openai/chat/completions",
        _ => "/v1/chat/completions",
    }
    .to_owned();
    Ok(request)
}

pub fn decode_anthropic_sse(bytes: &[u8]) -> Vec<WireEvent<MessagesEvent>> {
    decode_sse(&MessagesDecoder::new(Quirks::anthropic()), bytes)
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
    mut message: impl FnMut(&Turn<'_>) -> RigMessage,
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

    fn message(
        &self,
        turn: &Turn<'_>,
        media: &mut impl Iterator<Item = Option<UserContent>>,
    ) -> RigMessage {
        match turn.speaker {
            Speaker::User => RigMessage::User {
                content: turn
                    .parts
                    .iter()
                    .map(|part| {
                        media
                            .next()
                            .flatten()
                            .unwrap_or_else(|| UserContent::text(self.mark(part)))
                    })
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

    fn group_user_items(&self, body: &mut Value, turns: &[Turn<'_>]) {
        let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) else {
            return;
        };
        let mut users = turns
            .iter()
            .filter(|turn| turn.speaker == Speaker::User && !turn.parts.is_empty());
        let mut encoded = std::mem::take(items).into_iter().peekable();
        while let Some(mut item) = encoded.next() {
            if item["role"] == "user"
                && let Some(turn) = users.next()
                && let Some(parts) = item["content"].as_array_mut()
            {
                while parts.len() < turn.parts.len() {
                    let Some(mut next) = encoded
                        .next_if(|next| next["role"] == "user" && next["content"].is_array())
                    else {
                        break;
                    };
                    if let Some(more) = next["content"].as_array_mut() {
                        parts.append(more);
                    }
                }
                for part in parts {
                    if let Some(Value::String(text)) = part.get_mut("text") {
                        self.strip(text);
                    }
                    if part["type"] == "input_image"
                        && part["detail"] == "auto"
                        && let Some(fields) = part.as_object_mut()
                    {
                        fields.remove("detail");
                    }
                }
            }
            items.push(item);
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
    if let Some(provider) = ProviderId::new("anthropic", Format::Anthropic)
        && let Some(resolved) = Catalog::builtin().get(provider, model_id)
        && let Some(limit) = resolved.spec.output_limit()
    {
        return Some(u64::from(limit));
    }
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
mod chat_tests {
    use super::*;

    #[test]
    fn anthropic_max_output_tokens_uses_builtin_catalog_and_fallbacks() {
        // Built-in catalog models (including models absent from legacy substring list
        // and dated snapshots resolved by rig-core's catalog).
        assert_eq!(
            anthropic_max_output_tokens("claude-fable-5-2"),
            Some(128_000)
        );
        assert_eq!(
            anthropic_max_output_tokens("claude-sonnet-4-6-20260501"),
            Some(128_000)
        );
        assert_eq!(anthropic_max_output_tokens("claude-opus-4-0"), Some(32_000));
        assert_eq!(
            anthropic_max_output_tokens("claude-haiku-4-5-20251001"),
            Some(64_000)
        );
        // Models absent from the built-in catalog still resolve via fallback rules.
        assert_eq!(
            anthropic_max_output_tokens("claude-sonnet-4@20250514"),
            Some(64_000)
        );
        assert_eq!(
            anthropic_max_output_tokens("region/claude-opus-4@20250514"),
            Some(32_000)
        );
        assert_eq!(
            anthropic_max_output_tokens("claude-3-haiku-20240307"),
            Some(4_096)
        );
        assert_eq!(anthropic_max_output_tokens("claude-unknown-9"), None);
    }

    #[test]
    fn captured_generate_and_stream_requests_match_chat_wire() -> Result<(), FactoryError> {
        let fixture = include_str!("../../tests/turn/fixtures/agent_chat.jsonl");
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
        for line in fixture.lines() {
            let captured: Value =
                serde_json::from_str(line).map_err(|error| FactoryError::new(error.to_string()))?;
            let provider = captured["provider"]
                .as_str()
                .and_then(ChatProvider::from_id)
                .ok_or_else(|| FactoryError::new("unknown captured chat provider"))?;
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
            let request = chat_body(provider, "test-key", &exchange, mode)?;
            assert_eq!(request.path, captured["path"]);
            assert_eq!(request.body, *body);
            assert_eq!(request.headers["authorization"], "Bearer test-key");
        }
        Ok(())
    }
}
