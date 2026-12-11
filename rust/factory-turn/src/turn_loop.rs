//! The tool loop: send a step, dispatch its tool calls in order, feed the
//! results back, and stop at a final answer or at the step limit. The control
//! flow is rig's `AgentRun`; the wire messages sent to the provider stay this
//! crate's, since they must match the original byte for byte.

use std::collections::BTreeSet;

use futures_executor::block_on;
use rig_agent::run::{
    AgentRun, AgentRunStep, ModelTurn, ModelTurnOutcome, PendingToolCall, PromptError, TurnPolicy,
};
use rig_core::completion::AssistantMessage;
use rig_core::completion::Usage;
use rig_core::completion::message::{
    AssistantContent, CallId, Message as RigMessage, ToolCall, ToolFunction, ToolName,
};
use rig_core::tool::{ToolContext, ToolExecutionError, ToolResult};
use serde_json::{Value, json};

use crate::FactoryError;
use crate::provider::{AsyncProvider, Provider, ProviderReply, WireRequest};
use crate::reply_source::ReplySource;
use crate::retry::is_retryable;
use crate::turn_messages::{Message, Part, Role, ToolOutput, to_outcome};
use crate::turn_registry::TurnTools;
use crate::turn_tools::unknown_tool_message;
use crate::turn_wire::{AnthropicWire, ModelConfig, ModelStep, StopReason, TurnWire};

/// The most model steps one turn may take.
pub const MAX_STEPS: usize = 5;

const MISSING_KEY_MESSAGE: &str = "Anthropic API key is missing. Pass it using the 'apiKey' parameter or the ANTHROPIC_API_KEY environment variable.";

/// A finished turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnOutput<T = Vec<Message>> {
    pub text: String,
    pub finish_reason: &'static str,
    pub steps: usize,
    pub transcript: T,
    /// The call the turn stopped at, if it is waiting for an answer.
    pub parked: Option<ParkedCall>,
    /// Usage and tool activity of each model step, in order.
    pub step_records: Vec<StepRecord>,
}

impl<T> TurnOutput<T> {
    /// The turn's usage: every step's usage summed.
    pub fn usage(&self) -> Usage {
        self.step_records
            .iter()
            .fold(Usage::default(), |total, record| total + record.usage)
    }
}

/// A call the turn stopped at. Its step is in the transcript, without results.
#[derive(Clone, Debug, PartialEq)]
pub struct ParkedCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// One model step: its usage, the tool calls it asked for, and their results.
/// The results stay empty when the step ended the turn or parked.
#[derive(Clone, Debug, PartialEq)]
pub struct StepRecord {
    pub usage: Usage,
    pub tool_calls: Vec<Part>,
    pub tool_results: Vec<Part>,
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

/// Whether a call the model made may run.
pub enum Authorization {
    Allow,
    /// The handler does not run; the model receives `reason` as the tool output.
    Deny {
        reason: String,
    },
    /// The call waits for an answer from outside this turn. No call in the step
    /// runs; the turn ends with this call as [`TurnOutput::parked`].
    Park,
}

/// Decides, per call, whether the tool runs.
pub trait ToolAuthorizer {
    fn authorize(&self, name: &str, input: &Value) -> Authorization;
}

/// The caller's hooks into a running turn.
pub trait RunLifecycle {
    /// Called after each step's tool results join the transcript.
    fn checkpoint(&self, steps: usize, messages: &[Message]);
    /// Checked before each model call; a cancelled turn stops there.
    fn is_cancelled(&self) -> bool;
}

/// Allows every call, never cancels, and keeps no checkpoints.
pub struct Unrestricted;

impl ToolAuthorizer for Unrestricted {
    fn authorize(&self, _name: &str, _input: &Value) -> Authorization {
        Authorization::Allow
    }
}

impl RunLifecycle for Unrestricted {
    fn checkpoint(&self, _steps: usize, _messages: &[Message]) {}

    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Adapts a blocking [`Provider`] to the async driver.
struct Blocking<'a>(&'a dyn Provider);

impl AsyncProvider for Blocking<'_> {
    fn send(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send {
        std::future::ready(self.0.send(request))
    }
}

/// Runs one turn for `prompt` with `tools` available to the model.
pub fn run_turn(
    provider: &dyn Provider,
    config: &ModelConfig,
    prompt: &str,
    tools: &TurnTools,
) -> Result<TurnOutput, TurnFailure> {
    block_on(drive_turn(
        &Blocking(provider),
        &Unrestricted,
        &Unrestricted,
        config,
        prompt,
        tools,
    ))
}

/// Runs one turn over an async provider, consulting `authorizer` before each
/// call and `lifecycle` between steps.
pub async fn drive_turn<P, A, L>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    config: &ModelConfig,
    prompt: &str,
    tools: &TurnTools,
) -> Result<TurnOutput, TurnFailure>
where
    P: AsyncProvider,
    A: ToolAuthorizer,
    L: RunLifecycle,
{
    let api_key = config
        .api_key
        .as_deref()
        .ok_or(TurnFailure::MissingApiKey)?;
    let wire = AnthropicWire {
        config,
        api_key,
        prompt,
    };
    drive_turn_with(provider, authorizer, lifecycle, &wire, prompt, tools).await
}

/// Runs one turn over `wire`. The loop is the same for every provider wire;
/// only the request, the reading of a reply and the transcript differ.
pub async fn drive_turn_with<P, A, L, W>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    wire: &W,
    prompt: &str,
    tools: &TurnTools,
) -> Result<TurnOutput<W::Transcript>, TurnFailure>
where
    P: ReplySource,
    A: ToolAuthorizer,
    L: RunLifecycle,
    W: TurnWire,
{
    let start = TurnStart {
        run: AgentRun::new(RigMessage::user(prompt)).max_turns(MAX_STEPS),
        transcript: W::Transcript::default(),
        text: String::new(),
        finish_reason: "stop",
        steps: 0,
        step_records: Vec::new(),
        pending: None,
    };
    drive_from(provider, authorizer, lifecycle, wire, tools, start).await
}

/// A parked turn's transcript and the answer to the call it parked on. The
/// transcript's last step is the one the call came from; no results are recorded.
pub struct Resume<T> {
    pub transcript: T,
    pub call_id: String,
    pub decision: Authorization,
}

/// Resumes `resume.transcript` on the model's next call: the parked step is
/// replayed into a fresh run instead of asking the model again, and its parked
/// call takes `resume.decision` in place of the authorizer.
pub async fn resume_turn<P, A, L>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    config: &ModelConfig,
    prompt: &str,
    tools: &TurnTools,
    resume: Resume<Vec<Message>>,
) -> Result<TurnOutput, TurnFailure>
where
    P: AsyncProvider,
    A: ToolAuthorizer,
    L: RunLifecycle,
{
    let api_key = config
        .api_key
        .as_deref()
        .ok_or(TurnFailure::MissingApiKey)?;
    let wire = AnthropicWire {
        config,
        api_key,
        prompt,
    };
    resume_turn_with(
        provider, authorizer, lifecycle, &wire, prompt, tools, resume,
    )
    .await
}

/// Resumes a parked turn over `wire`; see [`resume_turn`].
pub async fn resume_turn_with<P, A, L, W>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    wire: &W,
    prompt: &str,
    tools: &TurnTools,
    resume: Resume<W::Transcript>,
) -> Result<TurnOutput<W::Transcript>, TurnFailure>
where
    P: ReplySource,
    A: ToolAuthorizer,
    L: RunLifecycle,
    W: TurnWire,
{
    let parked_error =
        || TurnFailure::Other(FactoryError::new("parked turn has no step to resume"));
    let messages = W::messages(&resume.transcript);
    let last = messages.last().ok_or_else(parked_error)?;
    if last.role != Role::Assistant {
        return Err(parked_error());
    }
    let parked = ModelStep {
        parts: last.parts.clone(),
        stop: StopReason::ToolUse,
    };
    let steps = messages
        .iter()
        .filter(|message| message.role == Role::Assistant)
        .count();
    let mut run = AgentRun::new(RigMessage::user(prompt)).max_turns(MAX_STEPS);
    match run.next_step().map_err(run_error)? {
        AgentRunStep::CallModel { .. } => {}
        _ => return Err(parked_error()),
    }
    let turn = model_turn(&parked, &Value::Null)?;
    match run.model_response(turn).map_err(run_error)? {
        ModelTurnOutcome::Continue { .. } => {}
        ModelTurnOutcome::NeedsResolution(_) | ModelTurnOutcome::TurnRetried => {
            return Err(parked_error());
        }
    }
    let start = TurnStart {
        run,
        transcript: resume.transcript,
        text: step_text(&parked),
        finish_reason: parked.stop.finish_reason(),
        steps,
        step_records: Vec::new(),
        pending: Some((resume.call_id, resume.decision)),
    };
    drive_from(provider, authorizer, lifecycle, wire, tools, start).await
}

/// Where a turn picks up: a fresh run, or a parked turn replayed to its call.
struct TurnStart<T> {
    run: AgentRun,
    transcript: T,
    text: String,
    finish_reason: &'static str,
    steps: usize,
    step_records: Vec<StepRecord>,
    /// The parked call and its answer; the answer replaces the authorizer once.
    pending: Option<(String, Authorization)>,
}

async fn drive_from<P, A, L, W>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    wire: &W,
    tools: &TurnTools,
    start: TurnStart<W::Transcript>,
) -> Result<TurnOutput<W::Transcript>, TurnFailure>
where
    P: ReplySource,
    A: ToolAuthorizer,
    L: RunLifecycle,
    W: TurnWire,
{
    let TurnStart {
        mut run,
        mut transcript,
        mut text,
        mut finish_reason,
        mut steps,
        mut step_records,
        mut pending,
    } = start;
    loop {
        match run.next_step() {
            Ok(AgentRunStep::CallModel { .. }) => {
                if lifecycle.is_cancelled() {
                    return Err(TurnFailure::Other(FactoryError::new("turn was cancelled")));
                }
                let request = wire
                    .request(&transcript, &tools.set)
                    .map_err(TurnFailure::Other)?;
                let reply = provider.reply(&request).await.map_err(TurnFailure::Other)?;
                if !(200..300).contains(&reply.status) {
                    return Err(api_error(reply));
                }
                let step = wire.read(&reply.body).map_err(TurnFailure::Other)?;
                steps += 1;
                text = step_text(&step);
                finish_reason = step.stop.finish_reason();
                let turn = model_turn(&step, &reply.body)?;
                step_records.push(StepRecord {
                    usage: step_usage(&reply.body),
                    tool_calls: tool_calls_of(&step),
                    tool_results: Vec::new(),
                });
                wire.record_step(&mut transcript, &request, &reply.body, step);
                match run.model_response(turn).map_err(run_error)? {
                    ModelTurnOutcome::Continue { .. } => {}
                    ModelTurnOutcome::NeedsResolution(_) | ModelTurnOutcome::TurnRetried => {
                        return Err(TurnFailure::Other(FactoryError::new(
                            "tool-call resolution is not used by this turn",
                        )));
                    }
                }
            }
            Ok(AgentRunStep::CallTools { calls }) => {
                let mut decided = Vec::with_capacity(calls.len());
                for call in calls {
                    let PendingToolCall::Execute(call) = call else {
                        return Err(TurnFailure::Other(FactoryError::new(
                            "tool call arguments are not a JSON object",
                        )));
                    };
                    let input = call.arguments();
                    let decision = match pending.take_if(|(id, _)| *id == call.id().to_string()) {
                        Some((_, decision)) => decision,
                        None => authorizer.authorize(call.name().as_str(), &input),
                    };
                    match decision {
                        Authorization::Allow => decided.push((call, input, None)),
                        Authorization::Deny { reason } => {
                            decided.push((call, input, Some(reason)));
                        }
                        Authorization::Park => {
                            let parked = ParkedCall {
                                id: call.id().to_string(),
                                name: call.name().to_string(),
                                input,
                            };
                            let mut output =
                                finished(text, finish_reason, steps, step_records, transcript);
                            output.parked = Some(parked);
                            return Ok(output);
                        }
                    }
                }
                let mut answers = Vec::with_capacity(decided.len());
                let mut parts = Vec::with_capacity(decided.len());
                for (call, input, denial) in decided {
                    let (result, output) = match denial {
                        None => {
                            let result = run_tool(tools, call.name(), &input).await;
                            let output = to_output(&result);
                            (result, output)
                        }
                        Some(reason) => (
                            ToolResult::skipped(reason.as_str()),
                            ToolOutput::Denied(reason),
                        ),
                    };
                    parts.push(Part::ToolResult {
                        id: call.id().to_string(),
                        name: call.name().to_string(),
                        input,
                        output,
                    });
                    answers.push(call.answer(result));
                }
                run.answer_all(answers).map_err(run_error)?;
                if let Some(record) = step_records.last_mut() {
                    record.tool_results.clone_from(&parts);
                }
                wire.record_results(&mut transcript, parts);
                lifecycle.checkpoint(steps, W::messages(&transcript));
            }
            Ok(AgentRunStep::Done(_)) => {
                return Ok(finished(
                    text,
                    finish_reason,
                    steps,
                    step_records,
                    transcript,
                ));
            }
            Err(PromptError::MaxTurns { .. }) => {
                return Ok(finished(
                    text,
                    "tool-calls",
                    steps,
                    step_records,
                    transcript,
                ));
            }
            Err(error) => return Err(run_error(error)),
        }
    }
}

fn finished<T>(
    text: String,
    finish_reason: &'static str,
    steps: usize,
    step_records: Vec<StepRecord>,
    transcript: T,
) -> TurnOutput<T> {
    TurnOutput {
        text,
        finish_reason,
        steps,
        step_records,
        transcript,
        parked: None,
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

fn step_usage(body: &Value) -> Usage {
    let usage = &body["usage"];
    let mut total = Usage::default();
    total.input_tokens = usage["input_tokens"].as_u64();
    total.output_tokens = usage["output_tokens"].as_u64();
    total.cached_input_tokens = usage["cache_read_input_tokens"].as_u64();
    total.cache_creation_input_tokens = usage["cache_creation_input_tokens"].as_u64();
    total
}

fn tool_calls_of(step: &ModelStep) -> Vec<Part> {
    step.parts
        .iter()
        .filter(|part| matches!(part, Part::ToolCall { .. }))
        .cloned()
        .collect()
}

fn api_error(reply: ProviderReply) -> TurnFailure {
    let message = reply.body["error"]["message"]
        .as_str()
        .map_or_else(|| reply.raw.clone(), str::to_owned);
    TurnFailure::ApiCall {
        status: reply.status,
        message,
        response_body: reply.raw,
        is_retryable: is_retryable(reply.status),
    }
}

fn run_error(error: PromptError) -> TurnFailure {
    TurnFailure::Other(FactoryError::new(error.to_string()))
}

/// The step as rig's model turn. Every tool name the model called is made
/// executable, so an unknown name reaches dispatch and is answered there, in
/// order with its siblings, rather than stopping the turn for resolution.
fn model_turn(step: &ModelStep, raw: &Value) -> Result<ModelTurn, TurnFailure> {
    let mut choice = Vec::with_capacity(step.parts.len());
    let mut executable = BTreeSet::new();
    for part in &step.parts {
        match part {
            Part::Text(text) => choice.push(AssistantContent::text(text.clone())),
            Part::ToolCall { id, name, input } => {
                let call_id = CallId::from_wire(id.clone());
                let tool_name = ToolName::new(name.clone()).map_err(|_| {
                    TurnFailure::Other(FactoryError::new("tool call without a name"))
                })?;
                executable.insert(name.clone());
                choice.push(AssistantContent::ToolCall(ToolCall::new(
                    call_id,
                    ToolFunction::new(tool_name, input.clone()),
                )));
            }
            Part::ToolResult { .. } => {}
        }
    }
    let policy = TurnPolicy::new(executable, None, None)
        .map_err(|error| TurnFailure::Other(FactoryError::new(error.to_string())))?;
    Ok(ModelTurn::new(
        AssistantMessage::new(choice.clone()),
        choice,
        Usage::default(),
        policy,
        raw.clone(),
    ))
}

/// Runs one call through the registry. A name nothing is registered under is
/// answered with the model-facing text the original gives for it.
async fn run_tool(tools: &TurnTools, name: &ToolName, input: &Value) -> ToolResult {
    let name = name.as_str();
    if !tools.set.contains(name) {
        let available: Vec<&str> = tools.available.iter().map(String::as_str).collect();
        return ToolResult::failed(
            ToolExecutionError::not_found(format!("no tool named `{name}` is registered"))
                .with_model_feedback(unknown_tool_message(name, &available)),
        );
    }
    let mut context = ToolContext::default();
    tools
        .set
        .execute(name, input.to_string(), &mut context)
        .await
}

/// The tool result as the transcript records it.
fn to_output(result: &ToolResult) -> ToolOutput {
    match result.error() {
        Some(error) => {
            ToolOutput::ErrorText(error.model_feedback().unwrap_or(error.message()).to_owned())
        }
        None => ToolOutput::Json(result.output().as_json().cloned().unwrap_or(Value::Null)),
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
            "responseMessages": output.transcript.iter().map(to_outcome).collect::<Vec<_>>(),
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
