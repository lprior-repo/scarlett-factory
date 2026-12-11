//! The provider request for one model step, and the reading of the answer.
//!
//! The request is built and encoded by rig-core's Anthropic Messages wire. Two
//! places fix up rig's output to the shipped original's bytes: `tool_result`
//! blocks (rig wraps the content in an array and rewrites empty error text),
//! and the top-level key order.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use rig_core::completion::CompletionRequest;
use rig_core::completion::message::{
    AssistantContent, AssistantMessage, CallId, Message as RigMessage, ToolChoice, ToolName,
    ToolResult, ToolResultContent,
};
use rig_core::operation::Completion;
use rig_core::providers::anthropic::{AnthropicConfig, Messages, ToolInputStreaming};
use rig_core::wire::{Body, Encoded, Mode, Wire};
use serde_json::{Map, Value, json};

use crate::FactoryError;
use crate::provider::WireRequest;
use crate::turn_messages::{Message, Part, Role, ToolOutput, upsert};
use crate::turn_tools::ToolSet;

/// The provider wire a turn speaks.
#[derive(Clone, Copy)]
pub enum WireKind {
    OpenAi,
    Anthropic,
}

pub const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Sent whenever a request carries tools. Every captured tool scenario has it.
pub const TOOLS_BETA: &str = "structured-outputs-2025-11-13";
/// The original's top-level key order; rig emits `messages` before `max_tokens`.
const TOP_LEVEL_ORDER: [&str; 6] = [
    "model",
    "max_tokens",
    "system",
    "messages",
    "tools",
    "tool_choice",
];

/// The model a turn calls. `api_key` is `None` when no key resolves.
#[derive(Clone, PartialEq)]
pub struct ModelConfig {
    pub model: String,
    pub max_tokens: u64,
    pub instructions: Option<String>,
    pub api_key: Option<String>,
}

impl std::fmt::Debug for ModelConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelConfig")
            .field("model", &self.model)
            .field("max_tokens", &self.max_tokens)
            .field("instructions", &self.instructions)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_never_contains_the_api_key() {
        let config = ModelConfig {
            model: "claude-test".to_owned(),
            max_tokens: 8,
            instructions: None,
            api_key: Some("sk-ant-secret-value".to_owned()),
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("sk-ant-secret-value"));
        assert!(debug.contains("<redacted>"));
    }
}

/// Builds the request for the next step: the prompt, then the messages so far.
pub fn build_request(
    config: &ModelConfig,
    api_key: &str,
    prompt: &str,
    history: &[Message],
    tools: &ToolSet,
    mode: Mode,
) -> Result<WireRequest, FactoryError> {
    let wire = anthropic_wire(api_key, !tools.is_empty(), config.model.as_str());

    let mut request =
        CompletionRequest::new(RigMessage::user(prompt)).max_tokens(config.max_tokens);
    if let Some(instructions) = &config.instructions {
        request = request.preamble(instructions.as_str());
    }
    // `messages()` would move the prompt to the end, so the history is appended
    // to the chat directly, after the prompt.
    for message in history {
        request.chat_history.push(Arc::new(to_rig(message)?));
    }
    if !tools.is_empty() {
        // Rig would rewrite root `allOf`/`anyOf`/`oneOf` in a typed definition;
        // the original sends each schema as given, so the tools go in raw.
        let definitions = tools
            .tool_definitions()
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name.to_string(),
                    "description": tool.description,
                    "input_schema": tool.parameters,
                })
            })
            .collect::<Vec<_>>();
        request = request
            .additional_params(json!({ "tools": definitions }))
            .tool_choice(ToolChoice::Auto);
    }

    encode_request(&wire, request, mode, |body| {
        restore_tool_results(body, history);
        restore_blank_prompt(body, prompt);
    })
}

/// The Anthropic Messages wire for `model`, sending the headers the original
/// sends: the pinned API version, and the tools beta only with tools.
pub(crate) fn anthropic_wire(api_key: &str, has_tools: bool, model: &str) -> Messages {
    let mut client = AnthropicConfig::new(api_key).with_version(ANTHROPIC_VERSION);
    if has_tools {
        client = client.with_beta(TOOLS_BETA);
    }
    client
        .completion(model)
        .with_tool_input_streaming(ToolInputStreaming::Off)
}

/// Encodes `request` on `wire` in `mode`, lets `fixup` repair rig's body to
/// the original's shape, and returns the request in the original's key order.
pub(crate) fn encode_request(
    wire: &impl Wire<Op = Completion, Payload = Encoded>,
    request: CompletionRequest,
    mode: Mode,
    fixup: impl FnOnce(&mut Value),
) -> Result<WireRequest, FactoryError> {
    let encoded = wire
        .encode(request, mode)
        .map_err(|error| FactoryError::new(error.to_string()))?;
    let (parts, body) = encoded.request.into_parts();
    let Body::Bytes(bytes) = body else {
        return Err(FactoryError::new("request has a multipart body"));
    };
    let mut body: Value =
        serde_json::from_slice(&bytes).map_err(|error| FactoryError::new(error.to_string()))?;
    fixup(&mut body);
    let body = order_top_level(body);

    let headers = parts
        .headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    Ok(WireRequest {
        path: parts.uri.path().to_owned(),
        headers,
        body,
    })
}

fn tool_name(name: &str) -> Result<ToolName, FactoryError> {
    ToolName::new(name).map_err(|error| FactoryError::new(error.to_string()))
}

/// The message in rig's form. Assistant messages carry text and tool calls;
/// tool messages carry tool results, one provider user message for all of them.
fn to_rig(message: &Message) -> Result<RigMessage, FactoryError> {
    match message.role {
        Role::Assistant => {
            let content = message
                .parts
                .iter()
                .map(|part| match part {
                    Part::Text(text) => Ok(AssistantContent::text(text.as_str())),
                    Part::ToolCall { id, name, input } => Ok(AssistantContent::tool_call(
                        id.as_str(),
                        tool_name(name)?,
                        input.clone(),
                    )),
                    Part::ToolResult { .. } => {
                        Err(FactoryError::new("tool result in an assistant message"))
                    }
                })
                .collect::<Result<Vec<_>, FactoryError>>()?;
            Ok(RigMessage::Assistant(AssistantMessage::new(content)))
        }
        Role::Tool => {
            let results = message
                .parts
                .iter()
                .map(|part| match part {
                    Part::ToolResult {
                        id, name, output, ..
                    } => Ok(ToolResult {
                        call: CallId::from_wire(id.as_str()),
                        name: tool_name(name)?,
                        content: vec![ToolResultContent::text(output_text(output))],
                        is_error: matches!(output, ToolOutput::ErrorText(_)),
                    }),
                    Part::Text(_) | Part::ToolCall { .. } => {
                        Err(FactoryError::new("non-result part in a tool message"))
                    }
                })
                .collect::<Result<Vec<_>, FactoryError>>()?;
            Ok(RigMessage::tool_results(results))
        }
    }
}

/// The `content` string the original sends for a tool output.
fn output_text(output: &ToolOutput) -> String {
    match output {
        ToolOutput::Json(value) => value.to_string(),
        ToolOutput::ErrorText(text) => text.clone(),
        ToolOutput::Denied(reason) => reason.clone(),
    }
}

/// Rewrites every `tool_result` block to the original's shape: a bare string
/// `content` (rig wraps it in an array), `is_error` only on errors. Rig encodes
/// each block from the history, so every `tool_use_id` names one of its results.
fn restore_tool_results(body: &mut Value, history: &[Message]) {
    // A provider may reuse a tool-use id across steps, so each id queues its
    // outputs in history order and every block takes the next one.
    let mut outputs: HashMap<&str, VecDeque<&ToolOutput>> = HashMap::new();
    for part in history.iter().flat_map(|message| message.parts.iter()) {
        if let Part::ToolResult { id, output, .. } = part {
            outputs.entry(id.as_str()).or_default().push_back(output);
        }
    }
    let Some(messages) = body["messages"].as_array_mut() else {
        return;
    };
    for block in messages
        .iter_mut()
        .filter_map(|message| message["content"].as_array_mut())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
    {
        let Some(id) = block["tool_use_id"].as_str() else {
            continue;
        };
        let Some(output) = outputs.get_mut(id).and_then(VecDeque::pop_front) else {
            continue;
        };
        *block = match output {
            ToolOutput::Json(_) | ToolOutput::Denied(_) => json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": output_text(output),
            }),
            ToolOutput::ErrorText(_) => json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": output_text(output),
                "is_error": true,
            }),
        };
    }
}

/// Rig drops a user text block whose `trim()` is empty, so a whitespace-only
/// prompt is missing. The original sends the prompt byte-exact, first, ahead
/// of the history.
fn restore_blank_prompt(body: &mut Value, prompt: &str) {
    if !prompt.trim().is_empty() {
        return;
    }
    if let Some(messages) = body["messages"].as_array_mut() {
        messages.insert(
            0,
            json!({"role": "user", "content": [{"type": "text", "text": prompt}]}),
        );
    }
}

/// Puts the top-level keys in the original's order; any other key follows.
fn order_top_level(body: Value) -> Value {
    let Value::Object(mut fields) = body else {
        return body;
    };
    let mut ordered = Map::new();
    for key in TOP_LEVEL_ORDER {
        if let Some(value) = fields.remove(key) {
            ordered.insert(key.to_owned(), value);
        }
    }
    ordered.extend(fields);
    Value::Object(ordered)
}

/// Why the model stopped, as the provider reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    ToolUse,
}

impl StopReason {
    /// The outcome's `finishReason` for this stop.
    pub fn finish_reason(self) -> &'static str {
        match self {
            StopReason::EndTurn => "stop",
            StopReason::ToolUse => "tool-calls",
        }
    }
}

/// One model step: its content in order, and why it stopped.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelStep {
    pub parts: Vec<Part>,
    pub stop: StopReason,
}

/// Reads a successful provider body. Only `text` and `tool_use` blocks and the
/// `end_turn` and `tool_use` stops are ported; anything else is an error.
pub fn parse_step(body: &Value) -> Result<ModelStep, FactoryError> {
    let blocks = body["content"]
        .as_array()
        .ok_or_else(|| FactoryError::new("provider body has no content array"))?;
    let parts = blocks
        .iter()
        .map(parse_block)
        .collect::<Result<Vec<_>, _>>()?;
    let stop = match body["stop_reason"].as_str() {
        Some("end_turn") => StopReason::EndTurn,
        Some("tool_use") => StopReason::ToolUse,
        other => {
            return Err(FactoryError::new(format!(
                "unported stop_reason: {other:?}"
            )));
        }
    };
    Ok(ModelStep { parts, stop })
}

fn parse_block(block: &Value) -> Result<Part, FactoryError> {
    match block["type"].as_str() {
        Some("text") => Ok(Part::Text(
            block["text"].as_str().unwrap_or_default().to_owned(),
        )),
        Some("tool_use") => Ok(Part::ToolCall {
            id: block["id"].as_str().unwrap_or_default().to_owned(),
            name: block["name"].as_str().unwrap_or_default().to_owned(),
            input: block["input"].clone(),
        }),
        other => Err(FactoryError::new(format!(
            "unported content block: {other:?}"
        ))),
    }
}

/// One provider's wire for a turn: how the transcript becomes a request, how a
/// reply becomes a model step, and how the step and its results are kept.
pub trait TurnWire {
    /// What the turn accumulates across its steps.
    type Transcript: Default;

    fn request(
        &self,
        transcript: &Self::Transcript,
        tools: &ToolSet,
    ) -> Result<WireRequest, FactoryError>;

    fn read(&self, reply: &Value) -> Result<ModelStep, FactoryError>;

    /// Records a step: the request sent, the reply read, and the step's parts.
    fn record_step(
        &self,
        transcript: &mut Self::Transcript,
        request: &WireRequest,
        reply: &Value,
        step: ModelStep,
    );

    /// Records a step's tool results, in the order its calls were answered.
    fn record_results(&self, transcript: &mut Self::Transcript, results: Vec<Part>);

    /// The messages the caller checkpoints after each step.
    fn messages(transcript: &Self::Transcript) -> &[Message];
}

/// The Anthropic Messages wire of one turn.
pub struct AnthropicWire<'a> {
    pub config: &'a ModelConfig,
    pub api_key: &'a str,
    pub prompt: &'a str,
}

impl TurnWire for AnthropicWire<'_> {
    type Transcript = Vec<Message>;

    fn request(
        &self,
        messages: &Self::Transcript,
        tools: &ToolSet,
    ) -> Result<WireRequest, FactoryError> {
        build_request(
            self.config,
            self.api_key,
            self.prompt,
            messages,
            tools,
            Mode::Unary,
        )
    }

    fn read(&self, reply: &Value) -> Result<ModelStep, FactoryError> {
        parse_step(reply)
    }

    fn record_step(
        &self,
        messages: &mut Self::Transcript,
        _request: &WireRequest,
        _reply: &Value,
        step: ModelStep,
    ) {
        upsert(
            messages,
            Message {
                role: Role::Assistant,
                parts: step.parts,
            },
        );
    }

    fn record_results(&self, messages: &mut Self::Transcript, results: Vec<Part>) {
        upsert(
            messages,
            Message {
                role: Role::Tool,
                parts: results,
            },
        );
    }

    fn messages(transcript: &Self::Transcript) -> &[Message] {
        transcript
    }
}
