//! The tool loop: send a step, dispatch its tool calls in order, feed the
//! results back, and stop at a final answer or at the step limit. The control
//! flow is rig's `AgentRun`; the wire messages sent to the provider stay this
//! crate's, since they must match the original byte for byte.

use std::collections::BTreeSet;

use futures_executor::block_on;
use mastra_contracts::goal::{AgentGoalSettings, GoalRecord};
use rig_agent::run::{
    AgentRun, AgentRunStep, ModelTurn, ModelTurnOutcome, PendingToolCall, PromptError,
    RetryRequest, TurnPolicy,
};
use rig_core::completion::AssistantMessage;
use rig_core::completion::Usage;
use rig_core::completion::message::{
    AssistantContent, CallId, Message as RigMessage, ToolCall, ToolFunction, ToolName,
};
use rig_core::tool::{ToolContext, ToolExecutionError, ToolResult};
use serde_json::{Value, json};

use crate::FactoryError;
use crate::goal_step::{
    GoalJudge, GoalStep, JUDGE_DEADLINE, SettledTurn, goal_step, settled_step_facts,
};
use crate::provider::{AsyncProvider, Provider, ProviderReply, WireRequest};
use crate::reply_source::ReplySource;
use crate::state_signal::{DrainPoint, NoSignals, StateSignals};
use crate::turn_messages::{Message, Part, ToolOutput, to_outcome};
use crate::turn_registry::TurnTools;
use crate::turn_tools::unknown_tool_message;
use crate::turn_wire::{AnthropicWire, ModelConfig, ModelStep, TurnWire};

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
    /// The goal step for this turn; `None` when the turn had no goal context.
    pub goal: Option<GoalStep>,
}

impl<T> TurnOutput<T> {
    /// The turn's usage: every step's usage summed.
    pub fn usage(&self) -> Usage {
        self.step_records
            .iter()
            .fold(Usage::default(), |total, record| total + record.usage)
    }
}

/// A turn's prompt and tools, and the goal it is judged against when it has one.
pub struct TurnCall<'a, J> {
    pub prompt: &'a str,
    pub tools: &'a TurnTools,
    pub goal: Option<GoalContext<'a, J>>,
}

impl<'a> TurnCall<'a, NoGoalJudge> {
    /// A turn with no goal to judge.
    pub fn new(prompt: &'a str, tools: &'a TurnTools) -> Self {
        Self {
            prompt,
            tools,
            goal: None,
        }
    }
}

/// The stored goal, the agent's settings and the judge the goal step runs on.
pub struct GoalContext<'a, J> {
    pub record: &'a GoalRecord,
    pub agent: &'a AgentGoalSettings,
    pub judge: &'a J,
    pub now_ms: i64,
    /// The goal is configured on the agent.
    pub goal_configured: bool,
    /// A background task is still running.
    pub background_pending: bool,
    /// The turn continues a previous one.
    pub continued: bool,
}

/// The judge of turns with no goal. It has no values, so it is never called.
pub enum NoGoalJudge {}

impl GoalJudge for NoGoalJudge {
    fn analyze(
        &self,
        _model_id: &str,
        _instructions: &str,
        _prompt: &[u16],
    ) -> impl Future<Output = Result<String, FactoryError>> + Send {
        async move { match *self {} }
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
    ApiCall { status: u16, message: String },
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
        TurnCall::new(prompt, tools),
    ))
}

/// Runs one turn over an async provider, consulting `authorizer` before each
/// call and `lifecycle` between steps.
pub async fn drive_turn<P, A, L, J>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    config: &ModelConfig,
    call: TurnCall<'_, J>,
) -> Result<TurnOutput, TurnFailure>
where
    P: AsyncProvider,
    A: ToolAuthorizer,
    L: RunLifecycle,
    J: GoalJudge + Sync,
{
    let api_key = config
        .api_key
        .as_deref()
        .ok_or(TurnFailure::MissingApiKey)?;
    let wire = AnthropicWire {
        config,
        api_key,
        prompt: call.prompt,
    };
    drive_turn_with(provider, authorizer, lifecycle, &wire, call).await
}

/// Runs one turn over `wire`. The loop is the same for every provider wire;
/// only the request, the reading of a reply and the transcript differ.
pub async fn drive_turn_with<P, A, L, W, J>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    wire: &W,
    call: TurnCall<'_, J>,
) -> Result<TurnOutput<W::Transcript>, TurnFailure>
where
    P: ReplySource,
    A: ToolAuthorizer,
    L: RunLifecycle,
    W: TurnWire,
    J: GoalJudge + Sync,
{
    drive_turn_seeded(
        provider,
        authorizer,
        lifecycle,
        wire,
        call,
        W::Transcript::default(),
    )
    .await
}

/// Runs one turn over `wire` from `transcript`, the steps and results a parked turn
/// left behind. The first model call carries the transcript after the prompt.
pub async fn drive_turn_seeded<P, A, L, W, J>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    wire: &W,
    call: TurnCall<'_, J>,
    transcript: W::Transcript,
) -> Result<TurnOutput<W::Transcript>, TurnFailure>
where
    P: ReplySource,
    A: ToolAuthorizer,
    L: RunLifecycle,
    W: TurnWire,
    J: GoalJudge + Sync,
{
    drive_turn_signaled(
        provider, authorizer, lifecycle, wire, call, transcript, &NoSignals,
    )
    .await
}

/// Like `drive_turn_seeded`, with `signals` run before each model call so it can add
/// state signals to the transcript that call carries.
pub async fn drive_turn_signaled<P, A, L, W, J, S>(
    provider: &P,
    authorizer: &A,
    lifecycle: &L,
    wire: &W,
    call: TurnCall<'_, J>,
    mut transcript: W::Transcript,
    signals: &S,
) -> Result<TurnOutput<W::Transcript>, TurnFailure>
where
    P: ReplySource,
    A: ToolAuthorizer,
    L: RunLifecycle,
    W: TurnWire,
    J: GoalJudge + Sync,
    S: StateSignals<W::Transcript>,
{
    let TurnCall {
        prompt,
        tools,
        goal,
    } = call;
    let mut run = AgentRun::new(RigMessage::user(prompt)).max_turns(MAX_STEPS);
    let mut text = String::new();
    let mut finish_reason = "stop";
    let mut step_records: Vec<StepRecord> = Vec::new();
    loop {
        match run.next_step() {
            Ok(AgentRunStep::CallModel { .. }) => {
                if lifecycle.is_cancelled() {
                    return Err(TurnFailure::Other(FactoryError::new("turn was cancelled")));
                }
                signals
                    .before_call(&mut transcript)
                    .map_err(TurnFailure::Other)?;
                let request = wire
                    .request(&transcript, &tools.set)
                    .map_err(TurnFailure::Other)?;
                let reply = provider.reply(&request).await.map_err(TurnFailure::Other)?;
                if !(200..300).contains(&reply.status) {
                    return Err(api_error(reply));
                }
                let step = wire.read(&reply.body).map_err(TurnFailure::Other)?;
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
                    ModelTurnOutcome::Continue { .. } => {
                        let stops = step_records.last().is_some_and(|r| r.tool_calls.is_empty());
                        if stops
                            && let Some(feedback) = signals
                                .drain(DrainPoint::BeforeStop, &mut transcript)
                                .map_err(TurnFailure::Other)?
                        {
                            run.retry_model_turn(RetryRequest::Feedback(feedback))
                                .map_err(run_error)?;
                            lifecycle.checkpoint(step_records.len(), W::messages(&transcript));
                        }
                    }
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
                    match authorizer.authorize(call.name().as_str(), &input) {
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
                            return Ok(TurnOutput {
                                text,
                                finish_reason,
                                steps: step_records.len(),
                                step_records,
                                transcript,
                                parked: Some(parked),
                                goal: None,
                            });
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
                signals
                    .drain(DrainPoint::AfterTools, &mut transcript)
                    .map_err(TurnFailure::Other)?;
                lifecycle.checkpoint(step_records.len(), W::messages(&transcript));
            }
            Ok(AgentRunStep::Done(_)) => {
                return Ok(finished(
                    text,
                    finish_reason,
                    step_records,
                    transcript,
                    prompt,
                    goal.as_ref(),
                )
                .await);
            }
            Err(PromptError::MaxTurns { .. }) => {
                return Ok(finished(
                    text,
                    "tool-calls",
                    step_records,
                    transcript,
                    prompt,
                    goal.as_ref(),
                )
                .await);
            }
            Err(error) => return Err(run_error(error)),
        }
    }
}

/// Settles a turn that ended without parking. A goal, if given, is judged over it.
async fn finished<T, J: GoalJudge + Sync>(
    text: String,
    finish_reason: &'static str,
    step_records: Vec<StepRecord>,
    transcript: T,
    prompt: &str,
    goal: Option<&GoalContext<'_, J>>,
) -> TurnOutput<T> {
    let goal = match goal {
        Some(goal) => Some(judge_settled_turn(goal, prompt, &text, &step_records).await),
        None => None,
    };
    TurnOutput {
        text,
        finish_reason,
        steps: step_records.len(),
        step_records,
        transcript,
        parked: None,
        goal,
    }
}

/// The goal step over a settled turn: the facts `evaluateGoal` reads, then the judge.
async fn judge_settled_turn<J: GoalJudge + Sync>(
    goal: &GoalContext<'_, J>,
    prompt: &str,
    text: &str,
    step_records: &[StepRecord],
) -> GoalStep {
    let tool_names: Vec<&str> = step_records
        .iter()
        .flat_map(|record| record.tool_calls.iter())
        .filter_map(|part| match part {
            Part::ToolCall { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    let facts = settled_step_facts(SettledTurn {
        goal_configured: goal.goal_configured,
        background_pending: goal.background_pending,
        continued: goal.continued,
        prompt,
        text,
        tool_names: &tool_names,
        steps: step_records.len(),
    });
    goal_step(
        goal.record,
        goal.agent,
        &facts,
        goal.judge,
        goal.now_ms,
        JUDGE_DEADLINE,
    )
    .await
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
        .map_or_else(|| reply.body.to_string(), str::to_owned);
    TurnFailure::ApiCall {
        status: reply.status,
        message,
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
            Part::ToolResult { .. } | Part::Signal { .. } => {}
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
            "responseMessages": output.transcript.iter().filter_map(to_outcome).collect::<Vec<_>>(),
        })),
        Err(TurnFailure::MissingApiKey) => Ok(json!({
            "ok": false,
            "name": "AI_LoadAPIKeyError",
            "message": MISSING_KEY_MESSAGE,
            "statusCode": null,
        })),
        Err(TurnFailure::ApiCall { status, message }) => Ok(json!({
            "ok": false,
            "name": "AI_APICallError",
            "message": message,
            "statusCode": status,
        })),
        Err(TurnFailure::Other(error)) => Err(error.clone()),
    }
}
