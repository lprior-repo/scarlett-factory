//! The tool loop: send a step, dispatch its tool calls in order, feed the
//! results back, and stop at a final answer or at the step limit.

use serde_json::{Value, json};

use crate::FactoryError;
use crate::provider::{Provider, ProviderReply};
use crate::retry::is_retryable;
use crate::turn_messages::{Message, Part, Role, ToolOutput, to_outcome, upsert};
use crate::turn_tools::{ToolSet, unknown_tool_message};
use crate::turn_wire::{ModelConfig, ModelStep, build_request, parse_step};

/// The most model steps one turn may take.
pub const MAX_STEPS: usize = 5;

const MISSING_KEY_MESSAGE: &str = "Anthropic API key is missing. Pass it using the 'apiKey' parameter or the ANTHROPIC_API_KEY environment variable.";

/// A finished turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnOutput {
    pub text: String,
    pub finish_reason: &'static str,
    pub steps: usize,
    pub messages: Vec<Message>,
}

/// Why a turn did not finish.
#[derive(Clone, Debug, PartialEq)]
pub enum TurnFailure {
    MissingApiKey,
    ApiCall {
        status: u16,
        message: String,
        response_body: String,
        is_retryable: bool,
    },
    Other(FactoryError),
}

/// Runs one turn for `prompt` with `tools` available to the model.
pub fn run_turn(
    provider: &dyn Provider,
    config: &ModelConfig,
    prompt: &str,
    tools: &ToolSet,
) -> Result<TurnOutput, TurnFailure> {
    let api_key = config
        .api_key
        .as_deref()
        .ok_or(TurnFailure::MissingApiKey)?;
    let mut messages: Vec<Message> = Vec::new();
    let mut steps = 0;
    loop {
        let request = build_request(config, api_key, prompt, &messages, tools);
        let reply = provider.send(&request).map_err(TurnFailure::Other)?;
        if !(200..300).contains(&reply.status) {
            return Err(api_error(reply));
        }
        let step = parse_step(&reply.body).map_err(TurnFailure::Other)?;
        steps += 1;
        let text = step_text(&step);
        let calls: Vec<Part> = step
            .parts
            .iter()
            .filter(|part| matches!(part, Part::ToolCall { .. }))
            .cloned()
            .collect();
        let finish_reason = step.stop.finish_reason();
        upsert(
            &mut messages,
            Message {
                role: Role::Assistant,
                parts: step.parts,
            },
        );
        if calls.is_empty() {
            return Ok(finished(text, finish_reason, steps, messages));
        }
        upsert(
            &mut messages,
            Message {
                role: Role::Tool,
                parts: dispatch(tools, &calls),
            },
        );
        if steps == MAX_STEPS {
            return Ok(finished(text, "tool-calls", steps, messages));
        }
    }
}

fn finished(
    text: String,
    finish_reason: &'static str,
    steps: usize,
    messages: Vec<Message>,
) -> TurnOutput {
    TurnOutput {
        text,
        finish_reason,
        steps,
        messages,
    }
}

fn step_text(step: &ModelStep) -> String {
    step.parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn api_error(reply: ProviderReply) -> TurnFailure {
    let message = reply.body["error"]["message"]
        .as_str()
        .map_or_else(|| reply.raw.clone(), str::to_owned);
    TurnFailure::ApiCall {
        status: reply.status,
        message,
        is_retryable: is_retryable(reply.status),
        response_body: reply.raw,
    }
}

/// Runs each call in the order the model made them. A failing or unknown tool
/// yields an error result for the model rather than ending the turn.
fn dispatch(tools: &ToolSet, calls: &[Part]) -> Vec<Part> {
    calls
        .iter()
        .filter_map(|call| match call {
            Part::ToolCall { id, name, input } => Some(Part::ToolResult {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
                output: run_tool(tools, name, input),
            }),
            _ => None,
        })
        .collect()
}

fn run_tool(tools: &ToolSet, name: &str, input: &Value) -> ToolOutput {
    match tools.find(name) {
        None => ToolOutput::ErrorText(unknown_tool_message(name, &tools.names())),
        Some(tool) => match tool.handler.call(input) {
            Ok(value) => ToolOutput::Json(value),
            Err(error) => ToolOutput::ErrorText(error.0),
        },
    }
}

/// The outcome as the original reports it: `ok` with the answer, or the error
/// name, message and HTTP status. A transport failure has no captured shape.
pub fn outcome_json(result: &Result<TurnOutput, TurnFailure>) -> Result<Value, FactoryError> {
    match result {
        Ok(output) => Ok(json!({
            "ok": true,
            "text": output.text,
            "finishReason": output.finish_reason,
            "steps": output.steps,
            "responseMessages": output.messages.iter().map(to_outcome).collect::<Vec<_>>(),
        })),
        Err(TurnFailure::MissingApiKey) => Ok(json!({
            "ok": false,
            "name": "AI_LoadAPIKeyError",
            "message": MISSING_KEY_MESSAGE,
            "statusCode": null,
        })),
        Err(TurnFailure::ApiCall {
            status,
            message,
            response_body,
            is_retryable,
        }) => Ok(json!({
            "ok": false,
            "name": "AI_APICallError",
            "message": message,
            "statusCode": status,
            "isRetryable": is_retryable,
            "responseBody": response_body,
        })),
        Err(TurnFailure::Other(error)) => Err(error.clone()),
    }
}
