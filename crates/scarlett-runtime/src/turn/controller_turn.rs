#[path = "controller_turn_batch.rs"]
mod batch;
mod compaction;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};

use rig_core::completion::Usage as RigUsage;
use rig_core::conversation::MessageId as RigMessageId;
use rig_memory::Anchor as RigUsageAnchor;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::pg::work_item_funding::FundingError;
use crate::turn::FactoryError;
pub use crate::turn::controller_chat::TurnFuture;
use crate::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, CancelFlag, build_chat_request, parse_chunk, usage_report,
};
use std::future::Future;

use crate::turn::controller_rows::finalize_stored_row;
use crate::turn::controller_rows::{
    UserSignal, assistant_metadata, assistant_start, call_part, denied_call_part, denied_tool_part,
    empty_text_part, error_part, result_part, step_start_part, stored_assistant, stored_tool_part,
    text_part,
};
use crate::turn::retry::is_retryable;
use crate::turn::round_driver::{self, RoundControl};
use crate::turn::thread_history::ThreadHistory;
use futures::StreamExt;

pub use crate::turn::controller_rows::{AuthenticatedTurn, AuthorId};

const CONTROLLER_REQUEST_TOKEN_BUDGET: usize = 4_194_304;
const REQUEST_BYTES_PER_ESTIMATED_TOKEN: usize = 3;
const CONTROLLER_RESPONSE_BYTES_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestBudget {
    pub remaining_tokens: usize,
    pub remaining_rounds: usize,
}

impl RequestBudget {
    #[must_use]
    pub fn after_request(self, request_tokens: usize) -> Option<Self> {
        Some(Self {
            remaining_tokens: self.remaining_tokens.checked_sub(request_tokens)?,
            remaining_rounds: self.remaining_rounds.checked_sub(1)?,
        })
    }
}

fn estimated_request_tokens(serialized_bytes: usize) -> usize {
    serialized_bytes.div_ceil(REQUEST_BYTES_PER_ESTIMATED_TOKEN)
}

fn merge_completion_usage(total: &mut Value, usage: &Value) {
    let Some(fields) = total.as_object_mut() else {
        return;
    };
    let Some(increment) = usage.as_object() else {
        return;
    };
    for (key, value) in increment {
        let merged = fields.get_mut(key).is_some_and(|existing| {
            if let (Some(before), Some(amount)) = (existing.as_u64(), value.as_u64())
                && let Some(sum) = before.checked_add(amount)
            {
                *existing = json!(sum);
                return true;
            }
            if let (Some(before), Some(amount)) = (existing.as_i64(), value.as_i64())
                && let Some(sum) = before.checked_add(amount)
            {
                *existing = json!(sum);
                return true;
            }
            if let (Some(before), Some(amount)) = (existing.as_f64(), value.as_f64()) {
                *existing = json!(before + amount);
                return true;
            }
            false
        });
        if !merged && !fields.contains_key(key) {
            fields.insert(key.clone(), value.clone());
        }
    }
}

pub trait IdSource: Send {
    fn next_id(&mut self) -> String;
}

pub trait Clock: Sync {
    fn now(&self) -> String;
}

pub enum InteractiveTool {
    Suspend(Value),
    Result(Value),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPermission {
    Allow,
    Ask,
    Deny,
    Default,
    Unavailable,
}

impl ToolPermission {
    fn blocked_reason(self) -> Option<&'static str> {
        match self {
            Self::Deny => Some("tool is denied by saved permission rules"),
            Self::Unavailable => {
                Some("saved tool permissions are unavailable; tool was not executed")
            }
            _ => None,
        }
    }
}

pub struct ToolInvocationContext<'a> {
    pub workspace: Option<&'a Value>,
}

pub trait AsyncToolRunner: Send {
    fn tool_permission<'a>(&'a mut self, _name: &'a str) -> TurnFuture<'a, ToolPermission> {
        Box::pin(async { ToolPermission::Default })
    }

    fn run<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>>;

    fn run_in_round<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        _remaining_rounds: usize,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        self.run(name, args)
    }

    fn execute_in_round<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        remaining_rounds: usize,
    ) -> TurnFuture<'a, Result<InteractiveTool, FactoryError>> {
        Box::pin(async move {
            self.run_in_round(name, args, remaining_rounds)
                .await
                .map(InteractiveTool::Result)
        })
    }

    fn invocation_workspace(&self) -> Option<&Value> {
        None
    }

    fn execute_with_context<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
        remaining_rounds: usize,
        _context: ToolInvocationContext<'a>,
    ) -> TurnFuture<'a, Result<InteractiveTool, FactoryError>> {
        self.execute_in_round(name, args, remaining_rounds)
    }

    fn take_failed_repair(&mut self) -> Option<FailedRepairEvidence> {
        None
    }

    fn interactive<'a>(
        &'a mut self,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Option<InteractiveTool>> {
        Box::pin(async { None })
    }

    fn resume_interactive<'a>(
        &'a mut self,
        _name: &'a str,
        _payload: Value,
        answer: Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move { Ok(answer) })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApprovalDecision {
    Approved,
    Denied { reason: String },
    Detached,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum WaitKind {
    Approval,
    Interactive(Value),
    InteractiveSchema { payload: Value, schema: Value },
}

#[derive(Clone, Serialize, Deserialize)]
pub enum WaitAnswer {
    Approved,
    AlwaysApproved,
    Denied(String),
    Interactive(Value),
}

#[derive(Serialize, Deserialize)]
pub struct TurnCheckpoint {
    pub config: TurnConfig,
    pub allowed_tools: Option<BTreeSet<String>>,
    chat: Vec<Value>,
    remaining: RequestBudget,
    rows: Vec<Value>,
    output_bytes: usize,
    open: Option<Open>,
    call_ids: BTreeSet<String>,
    batch: ToolBatch,
}

impl TurnCheckpoint {
    #[must_use]
    pub fn rows(&self) -> &[Value] {
        &self.rows
    }
}

pub trait AsyncApprovalGate: Send {
    fn durable(&self) -> bool {
        false
    }

    fn checkpoint<'a>(
        &'a mut self,
        _call: &'a str,
        _name: &'a str,
        _args: &'a Value,
        _kind: WaitKind,
        _state: TurnCheckpoint,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn begin_effect(&mut self) -> TurnFuture<'_, Result<(), FactoryError>> {
        Box::pin(async { Ok(()) })
    }

    fn arm_interactive(&mut self, _call: &str, _name: &str) -> Result<String, FactoryError> {
        Err(FactoryError::new("interactive gate unavailable"))
    }

    fn arm_interactive_schema(&mut self, call: &str, name: &str, _schema: Option<&Value>) -> Result<String, FactoryError> {
        self.arm_interactive(call, name)
    }

    fn await_interactive<'a>(
        &'a mut self,
        _call: &'a str,
    ) -> TurnFuture<'a, Result<Option<Value>, FactoryError>> {
        Box::pin(async { Err(FactoryError::new("interactive gate unavailable")) })
    }

    fn arm<'a>(
        &'a mut self,
        call_id: &'a str,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>>;

    fn decide<'a>(
        &'a mut self,
        call_id: &'a str,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>>;
}

pub trait AsyncRowSink: Send {
    fn save<'a>(&'a mut self, rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>>;

    fn reserve_request<'a>(
        &'a mut self,
        logical_turn_id: &'a str,
        current: RequestBudget,
        request_tokens: usize,
    ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>>;
}

pub trait AsyncEventSink: Send {
    fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnTerminalReason {
    Complete,
    BudgetExhausted,
    FailedRepair(FailedRepairEvidence),
    Aborted,
    ProviderError,
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "The final checked tree {tree} failed unfiltered tests for package {package} (exit code {exit_code})."
)]
pub struct FailedRepairEvidence {
    pub tree: String,
    pub package: String,
    pub exit_code: i64,
    pub stdout_tail: String,
    pub stderr_tail: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnCompletion {
    pub rows: Vec<Value>,
    pub terminal: TurnTerminalReason,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnConfig {
    pub model: String,
    pub provider: String,
    pub instructions: String,
    pub logical_turn_id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub tools: Vec<Value>,
    pub max_steps: usize,
    pub yolo: bool,
}

pub struct AsyncTurnDeps<'a> {
    pub provider: &'a dyn AsyncChatProvider,
    pub ids: &'a mut dyn IdSource,
    pub clock: &'a dyn Clock,
    pub tools: &'a mut dyn AsyncToolRunner,
    pub approval: &'a mut dyn AsyncApprovalGate,
    pub cancel: CancelFlag,
    pub history: &'a (dyn ThreadHistory + Sync),
    pub sink: &'a mut dyn AsyncRowSink,
}
pub async fn send_async_streaming<'a>(
    config: &'a TurnConfig,
    text: &'a str,
    deps: AsyncTurnDeps<'a>,
    emit: &'a mut dyn AsyncEventSink,
) -> Result<TurnCompletion, FactoryError> {
    AsyncTurn {
        config,
        deps,
        emit,
        rows: Vec::new(),
        output_bytes: 0,
        empty_replies: 0,
        busy: None,
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools: None,
        usage_anchor: None,
        completion_usage: None,
        carried_usage: None,
        compaction: compaction::Compaction::default(),
    }
    .run(text, None, None)
    .await
}

pub async fn send_role_async_streaming<'a>(
    config: &'a TurnConfig,
    text: &str,
    allowed_tools: &'a BTreeSet<String>,
    deps: AsyncTurnDeps<'a>,
    emit: &'a mut dyn AsyncEventSink,
) -> Result<TurnCompletion, FactoryError> {
    AsyncTurn {
        config,
        deps,
        emit,
        rows: Vec::new(),
        output_bytes: 0,
        empty_replies: 0,
        busy: None,
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools: Some(allowed_tools),
        usage_anchor: None,
        completion_usage: None,
        carried_usage: None,
        compaction: compaction::Compaction::default(),
    }
    .run(text, None, None)
    .await
}

pub struct InitialSignal<'a> {
    pub id: &'a str,
    pub created_at: &'a str,
    pub payload: &'a Value,
}

impl InitialSignal<'_> {
    pub fn row(&self, text: &str, thread: &str, resource: &str) -> Value {
        UserSignal::with_signal(self.id, text, self.created_at, self.payload).row(thread, resource)
    }
}

pub async fn send_signal_async_streaming<'a>(
    config: &'a TurnConfig,
    text: &str,
    signal: InitialSignal<'_>,
    permitted_tools: Option<&'a BTreeSet<String>>,
    deps: AsyncTurnDeps<'a>,
    emit: &mut dyn AsyncEventSink,
) -> Result<TurnCompletion, FactoryError> {
    AsyncTurn {
        config,
        deps,
        emit,
        rows: Vec::new(),
        output_bytes: 0,
        empty_replies: 0,
        busy: None,
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools,
        usage_anchor: None,
        completion_usage: None,
        carried_usage: None,
        compaction: compaction::Compaction::default(),
    }
    .run(text, None, Some(signal))
    .await
}

#[derive(Clone, Serialize, Deserialize)]
struct ToolBatch {
    mid: String,
    now: String,
    response: String,
    base: usize,
    call_count: usize,
    remaining_calls: std::collections::VecDeque<(CallAcc, Value)>,
    stored: Vec<Value>,
    wire: Vec<Value>,
    tool_rows: Vec<Value>,
    index: usize,
}

pub async fn resume_async_streaming<'a>(
    state: TurnCheckpoint,
    kind: WaitKind,
    answer: WaitAnswer,
    deps: AsyncTurnDeps<'a>,
    emit: &mut dyn AsyncEventSink,
) -> Result<TurnCompletion, FactoryError> {
    let mut turn = AsyncTurn {
        config: &state.config,
        deps,
        emit,
        rows: state.rows,
        output_bytes: state.output_bytes,
        empty_replies: 0,
        busy: None,
        live: Some(state.batch.mid.clone()),
        open: state.open,
        call_ids: state.call_ids,
        permitted_tools: state.allowed_tools.as_ref(),
        usage_anchor: None,
        completion_usage: None,
        carried_usage: None,
        compaction: compaction::Compaction::default(),
    };
    turn.emit(json!({"type":"agent_start"})).await?;
    let parts = turn
        .open
        .iter()
        .flat_map(|open| open.parts.iter())
        .chain(&state.batch.stored)
        .cloned()
        .chain(
            state
                .batch
                .remaining_calls
                .iter()
                .map(|(call, args)| call_part(&call.id, &call.name, args)),
        )
        .collect();
    let message = assistant_start(
        &state.batch.mid,
        &state.config.thread_id,
        &state.batch.now,
        parts,
        assistant_metadata(&state.config.model, &state.config.provider),
    );
    turn.emit(json!({"type":"message_start","message":message}))
        .await?;
    turn.continue_rounds(
        state.chat,
        state.remaining,
        false,
        Some((state.batch, kind, answer)),
    )
    .await
}

const MAX_EMPTY_REPLIES: usize = 4;
const MAX_BROKEN_REPLIES: usize = 4;
const MAX_BUSY_REPLIES: usize = 3;
const CANCEL_POLL: std::time::Duration = std::time::Duration::from_millis(100);
const EMPTY_REPLY_NOTICE: &str = "Your last reply had no text and no tool call. Continue the task: call the next tool, or answer in text if the task is finished.";

struct AsyncTurn<'config, 'a, 'sink> {
    config: &'config TurnConfig,
    deps: AsyncTurnDeps<'a>,
    emit: &'sink mut dyn AsyncEventSink,
    rows: Vec<Value>,
    output_bytes: usize,
    empty_replies: usize,
    busy: Option<FactoryError>,
    live: Option<String>,
    open: Option<Open>,
    call_ids: BTreeSet<String>,
    permitted_tools: Option<&'config BTreeSet<String>>,
    usage_anchor: Option<RigUsageAnchor>,
    completion_usage: Option<Value>,
    carried_usage: Option<Value>,
    compaction: compaction::Compaction,
}

impl AsyncTurn<'_, '_, '_> {
    async fn emit(&mut self, event: Value) -> Result<(), FactoryError> {
        self.emit.emit(event).await
    }

    async fn run(
        mut self,
        text: &str,
        authenticated: Option<AuthenticatedTurn<'_>>,
        signal: Option<InitialSignal<'_>>,
    ) -> Result<TurnCompletion, FactoryError> {
        if self.config.logical_turn_id.is_empty()
            || self.config.logical_turn_id.len() > 256
            || self.config.logical_turn_id.contains('\0')
        {
            return Err(FactoryError::new("controller logical turn id is invalid"));
        }
        let (id, created_at);
        let user = match &signal {
            Some(signal) => {
                UserSignal::with_signal(signal.id, text, signal.created_at, signal.payload)
            }
            None => {
                id = self.deps.ids.next_id();
                created_at = self.deps.clock.now();
                UserSignal::new(&id, text, &created_at, authenticated)
            }
        };
        if signal.is_none() {
            self.rows
                .push(user.row(&self.config.thread_id, &self.config.resource_id));
        }
        self.emit(json!({"type":"agent_start"})).await?;
        self.emit(json!({"type":"message_start","message":user.start()}))
            .await?;
        self.emit(json!({"type":"message_end","id":user.id()}))
            .await?;
        let mut chat = vec![json!({"role":"system","content":self.config.instructions})];
        chat.extend(self.deps.history.prompt_messages()?);
        chat.push(json!({"role":"user","content":text}));
        let mut completion = self
            .continue_rounds(
                chat,
                RequestBudget {
                    remaining_tokens: CONTROLLER_REQUEST_TOKEN_BUDGET,
                    remaining_rounds: self.config.max_steps,
                },
                authenticated.is_some(),
                None,
            )
            .await?;
        if signal.is_some() {
            completion.rows.insert(
                0,
                user.row(&self.config.thread_id, &self.config.resource_id),
            );
        }
        Ok(completion)
    }

    async fn continue_rounds(
        &mut self,
        mut chat: Vec<Value>,
        remaining: RequestBudget,
        authenticated: bool,
        resumed: Option<(ToolBatch, WaitKind, WaitAnswer)>,
    ) -> Result<TurnCompletion, FactoryError> {
        let max_steps = remaining.remaining_rounds;
        let resumed = match resumed {
            Some((batch, kind, answer)) => {
                self.tool_batch(&mut chat, &remaining, batch, Some((kind, answer)))
                    .await
            }
            None => Ok(RoundControl::Continue),
        };
        let request = build_chat_request(&self.config.model, &[], &self.config.tools);
        let mut rounds = AsyncControllerRounds {
            turn: self,
            chat,
            remaining,
            request,
        };
        let result = match resumed {
            Ok(RoundControl::Continue) => round_driver::drive(&mut rounds, max_steps).await,
            Ok(RoundControl::Break(end)) => Ok(round_driver::DriveOutcome::Stopped(end)),
            Err(error) => Err(error),
        };
        let terminal = match result {
            Err(ControllerRoundError::Persist(failure)) if failure.name == "TurnCancelledError" => {
                TurnTerminalReason::Aborted
            }
            Err(ControllerRoundError::Persist(failure)) => {
                let turn = &mut rounds.turn;
                let now = turn.deps.clock.now();
                if let Some(open) = turn.open.take() {
                    // A yolo step keeps its message both open and live; end it once.
                    if turn.live.as_deref() == Some(open.mid.as_str()) {
                        turn.live = None;
                    }
                    let event = turn.end_assistant_message(&open.mid);
                    turn.emit(event).await?;
                    turn.rows.push(stored_assistant(
                        &open.mid,
                        &turn.config.thread_id,
                        &turn.config.resource_id,
                        &now,
                        open.parts,
                        None,
                        Some(assistant_metadata(
                            &turn.config.model,
                            &turn.config.provider,
                        )),
                    ));
                }
                if let Some(id) = turn.live.take() {
                    let event = turn.end_assistant_message(&id);
                    turn.emit(event).await?;
                }
                let id = turn.deps.ids.next_id();
                turn.rows.push(stored_assistant(
                    &id,
                    &turn.config.thread_id,
                    &turn.config.resource_id,
                    &now,
                    vec![error_part(json!({"name":failure.name}), &now)],
                    None,
                    Some(assistant_metadata(
                        &turn.config.model,
                        &turn.config.provider,
                    )),
                ));
                turn.persist_rows(authenticated).await?;
                return Err(failure.error);
            }
            Err(ControllerRoundError::Direct(error)) => {
                rounds.turn.close_open().await?;
                return Err(error);
            }
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish("complete"))) => {
                TurnTerminalReason::Complete
            }
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish("aborted"))) => {
                TurnTerminalReason::Aborted
            }
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish("error"))) => {
                TurnTerminalReason::ProviderError
            }
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish(_))) => {
                TurnTerminalReason::Complete
            }
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::BudgetExhausted))
            | Ok(round_driver::DriveOutcome::LimitReached) => {
                rounds.turn.deps.tools.take_failed_repair().map_or(
                    TurnTerminalReason::BudgetExhausted,
                    TurnTerminalReason::FailedRepair,
                )
            }
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Detached)) => {
                TurnTerminalReason::Detached
            }
        };
        rounds.turn.close_open().await?;
        let mut end = json!({"type":"agent_end","reason":match &terminal {
            TurnTerminalReason::Complete => "complete",
            TurnTerminalReason::BudgetExhausted => "budget_exhausted",
            TurnTerminalReason::FailedRepair(_) => "failed_repair",
            TurnTerminalReason::Aborted => "aborted",
            TurnTerminalReason::ProviderError => "error",
            TurnTerminalReason::Detached => "detached",
        }});
        if let TurnTerminalReason::FailedRepair(failure) = &terminal {
            end["evidence"] = rounds.turn.record_failed_repair(failure);
        }
        rounds.turn.persist_rows(authenticated).await?;
        rounds.turn.emit(end).await?;
        Ok(TurnCompletion {
            rows: std::mem::take(&mut rounds.turn.rows),
            terminal,
        })
    }

    fn record_failed_repair(&mut self, failure: &FailedRepairEvidence) -> Value {
        let evidence = json!({"tree":failure.tree,"package":failure.package,
            "exit_code":failure.exit_code,"diagnostic":failure.to_string(),
            "stdout_tail":failure.stdout_tail,"stderr_tail":failure.stderr_tail});
        let now = self.deps.clock.now();
        self.rows.push(stored_assistant(
            &self.deps.ids.next_id(), &self.config.thread_id, &self.config.resource_id, &now,
            vec![error_part(json!({"name":"FailedRepairError","message":evidence["diagnostic"],"evidence":evidence}), &now)],
            None, Some(assistant_metadata(&self.config.model, &self.config.provider)),
        ));
        evidence
    }

    async fn round(
        &mut self,
        chat: &mut Vec<Value>,
        remaining: &mut RequestBudget,
        request: &mut Value,
    ) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
        if self.cancelled() {
            return Err(ControllerRoundError::Persist(StepFailure::cancelled(
                FactoryError::new("controller turn cancelled"),
            )));
        }
        self.compact(chat, request, remaining).await?;
        request["messages"] = Value::Array(std::mem::take(chat));
        let bytes = crate::turn::thread_history::serialized_size(request)
            .map_err(ControllerRoundError::Direct)?;
        let budget = self
            .deps
            .sink
            .reserve_request(
                &self.config.logical_turn_id,
                *remaining,
                estimated_request_tokens(bytes),
            )
            .await
            .map_err(|error| ControllerRoundError::Persist(StepFailure::request_budget(error)))?;
        let Some(budget) = budget else {
            return Ok(RoundControl::Break(ControllerEnd::BudgetExhausted));
        };
        *remaining = budget;
        let busy = self.busy.take();
        let reply = self.deps.provider.stream(request, &self.deps.cancel).await;
        if !matches!(&reply, Ok(AsyncChatReply::Status { .. })) {
            let Value::Array(messages) = request["messages"].take() else {
                return Err(ControllerRoundError::Direct(FactoryError::new(
                    "missing controller messages",
                )));
            };
            *chat = messages;
        }
        match reply {
            Err(error) if self.provider_cancelled(&error) => {
                Ok(RoundControl::Break(ControllerEnd::Finish("aborted")))
            }
            Err(error) => {
                if is_busy(&error) && self.may_ask_again(remaining, MAX_BUSY_REPLIES) {
                    self.wait_out(error, "busy").await;
                    return Ok(RoundControl::Continue);
                }
                let unpaid = error.0 == FundingError::AttemptAllowanceExceeded.to_string();
                let error = busy.filter(|_| unpaid).unwrap_or(error);
                Err(ControllerRoundError::Persist(StepFailure::provider(error)))
            }
            Ok(AsyncChatReply::Status {
                status,
                url,
                headers,
                body,
            }) => {
                self.provider_error(status, &url, request, &headers, &body)
                    .await
                    .map_err(ControllerRoundError::Direct)?;
                Ok(RoundControl::Break(ControllerEnd::Finish("error")))
            }
            Ok(AsyncChatReply::Stream(mut chunks)) => {
                self.begin_completion();
                let mut response = String::new();
                let mut calls: BTreeMap<u64, CallAcc> = BTreeMap::new();
                let mut message: Option<String> = self.open.as_ref().map(|open| open.mid.clone());
                let mut text_part_started = false;
                let mut thinking_bytes = 0;
                let mut ending = None;
                if let Some(open) = self.open.as_mut() {
                    open.parts.push(json!({"type":"step-start","createdAt":self.deps.clock.now(),"model":format!("{}/{}",self.config.provider,self.config.model)}));
                }
                while let Some(item) = chunks.next().await {
                    let chunk = match item.and_then(reject_refused_completion) {
                        Ok(chunk) => chunk,
                        Err(error) if self.provider_cancelled(&error) => break,
                        Err(error) => {
                            if response.is_empty()
                                && calls.is_empty()
                                && let Some((kind, limit)) = if is_busy(&error) {
                                    Some(("busy", MAX_BUSY_REPLIES))
                                } else {
                                    interrupted_reply(&error).map(|kind| (kind, MAX_BROKEN_REPLIES))
                                }
                                && self.ask_again(remaining, limit)
                            {
                                self.wait_out(error, kind).await;
                                return Ok(RoundControl::Continue);
                            }
                            return Err(ControllerRoundError::Persist(StepFailure::provider(
                                error,
                            )));
                        }
                    };
                    if let Some(usage) = usage_report(&chunk) {
                        self.record_usage_anchor(usage, chat.len());
                        self.record_completion_usage(usage);
                        self.emit(json!({"type":"usage","usage":usage}))
                            .await
                            .map_err(ControllerRoundError::Direct)?;
                        if self.cancelled() {
                            break;
                        }
                        continue;
                    }
                    let delta = parse_chunk(&chunk)
                        .map_err(StepFailure::provider)
                        .map_err(ControllerRoundError::Persist)?;
                    thinking_bytes += thinking_len(&chunk);
                    ending = delta.finish_reason.or(ending);
                    if let Some(piece) = delta.text.as_deref().filter(|piece| !piece.is_empty()) {
                        if self.open.is_some() && !text_part_started {
                            if let Some(open) = &self.open {
                                self.emit(json!({"type":"message_update","id":open.mid,"event":{"type":"part","index":open.live,"part":empty_text_part()}})).await.map_err(ControllerRoundError::Direct)?;
                            }
                            text_part_started = true;
                        }
                        if self.open.is_none() && self.live.is_none() {
                            let id = message.clone().unwrap_or_else(|| self.deps.ids.next_id());
                            let now = self.deps.clock.now();
                            self.emit(json!({"type":"message_start","message":assistant_start(&id,&self.config.thread_id,&now,vec![empty_text_part()],assistant_metadata(&self.config.model,&self.config.provider))})).await.map_err(ControllerRoundError::Direct)?;
                            self.live = Some(id.clone());
                            message = Some(id);
                        }
                        self.output_bytes = streamed_output_bytes(self.output_bytes, piece.len())
                            .map_err(StepFailure::provider)
                            .map_err(ControllerRoundError::Persist)?;
                        let id = match &message {
                            Some(id) => id.clone(),
                            None => {
                                let id = self.deps.ids.next_id();
                                let now = self.deps.clock.now();
                                self.emit(json!({"type":"message_start","message":assistant_start(&id,&self.config.thread_id,&now,vec![empty_text_part()],assistant_metadata(&self.config.model,&self.config.provider))})).await.map_err(ControllerRoundError::Direct)?;
                                self.live = Some(id.clone());
                                message = Some(id.clone());
                                id
                            }
                        };
                        response.push_str(piece);
                        self.emit(json!({"type":"message_update","id":id,"event":{"type":"text-delta","delta":piece}})).await.map_err(ControllerRoundError::Direct)?;
                    }
                    for call in delta.tool_calls {
                        let mid = match &message {
                            Some(mid) => mid.clone(),
                            None => {
                                let mid = self.deps.ids.next_id();
                                message = Some(mid.clone());
                                mid
                            }
                        };
                        let fresh_id = if calls.contains_key(&call.index) {
                            None
                        } else {
                            call.id.map(|id| {
                                unique_call_id(id, |candidate| {
                                    self.call_ids.contains(candidate)
                                        || calls.values().any(|known| known.id == candidate)
                                })
                            })
                        };
                        let acc = match calls.entry(call.index) {
                            Entry::Occupied(entry) => entry.into_mut(),
                            Entry::Vacant(entry) => {
                                let (Some(id), Some(name)) = (fresh_id, call.name) else {
                                    return Err(ControllerRoundError::Persist(
                                        StepFailure::arguments(FactoryError::new(
                                            "tool call delta has no id or name",
                                        )),
                                    ));
                                };
                                self.emit(json!({"type":"tool_input_start","threadId":self.config.thread_id,"toolCallId":id,"toolName":name,"messageId":mid})).await.map_err(ControllerRoundError::Direct)?;
                                entry.insert(CallAcc {
                                    id,
                                    name,
                                    args: String::new(),
                                })
                            }
                        };
                        if let Some(fragment) =
                            call.arguments.filter(|fragment| !fragment.is_empty())
                        {
                            self.output_bytes =
                                streamed_output_bytes(self.output_bytes, fragment.len())
                                    .map_err(StepFailure::provider)
                                    .map_err(ControllerRoundError::Persist)?;
                            acc.args.push_str(&fragment);
                            self.emit(json!({"type":"tool_input_delta","threadId":self.config.thread_id,"toolCallId":acc.id,"argsTextDelta":fragment,"toolName":acc.name,"messageId":mid})).await.map_err(ControllerRoundError::Direct)?;
                        }
                    }
                    if self.cancelled() {
                        break;
                    }
                }
                if self.cancelled() {
                    let now = self.deps.clock.now();
                    if let Some(partial) = message {
                        if let Some(id) = self.live.take() {
                            let event = self.end_assistant_message(&id);
                            self.emit(event)
                                .await
                                .map_err(ControllerRoundError::Direct)?;
                        }
                        let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                        if !response.is_empty() {
                            parts.push(text_part(&response, &now));
                        }
                        if !parts.is_empty() {
                            let row = stored_assistant(
                                &partial,
                                &self.config.thread_id,
                                &self.config.resource_id,
                                &now,
                                parts,
                                (!response.is_empty()).then_some(response.as_str()),
                                Some(assistant_metadata(
                                    &self.config.model,
                                    &self.config.provider,
                                )),
                            );
                            self.rows.push(row);
                        }
                    }
                    return Ok(RoundControl::Break(ControllerEnd::Finish("aborted")));
                }
                if calls.is_empty() {
                    let pending = self
                        .deps
                        .history
                        .finish_with_pending_user_messages()
                        .map_err(ControllerRoundError::Direct)?;
                    if let Some(pending) = pending {
                        if !response.is_empty() {
                            if let Some(id) = message {
                                let now = self.deps.clock.now();
                                let event = self.end_assistant_message(&id);
                                self.emit(event)
                                    .await
                                    .map_err(ControllerRoundError::Direct)?;
                                self.live = None;
                                let mut parts =
                                    self.open.take().map(|open| open.parts).unwrap_or_default();
                                parts.push(text_part(&response, &now));
                                self.rows.push(stored_assistant(
                                    &id,
                                    &self.config.thread_id,
                                    &self.config.resource_id,
                                    &now,
                                    parts,
                                    Some(&response),
                                    Some(assistant_metadata(
                                        &self.config.model,
                                        &self.config.provider,
                                    )),
                                ));
                            }
                            chat.push(json!({"role":"assistant","content":response}));
                        } else {
                            self.close_open()
                                .await
                                .map_err(ControllerRoundError::Direct)?;
                        }
                        for (text, metadata) in pending {
                            let id = self.deps.ids.next_id();
                            let now = self.deps.clock.now();
                            let signal = UserSignal::with_signal(&id, &text, &now, &metadata);
                            self.emit(json!({"type":"message_start","message":signal.start()}))
                                .await
                                .map_err(ControllerRoundError::Direct)?;
                            self.emit(json!({"type":"message_end","id":id}))
                                .await
                                .map_err(ControllerRoundError::Direct)?;
                            self.rows
                                .push(signal.row(&self.config.thread_id, &self.config.resource_id));
                            chat.push(json!({"role":"user","content":text}));
                        }
                        return Ok(RoundControl::Continue);
                    }
                    if response.is_empty() {
                        if self.ask_again(remaining, MAX_EMPTY_REPLIES) {
                            let wait =
                                std::time::Duration::from_secs((1 << self.empty_replies) - 2);
                            tracing::warn!(model = %self.config.model, ?ending, thinking_bytes, wait_s = wait.as_secs(), "model reply was empty; asking again");
                            pause(&self.deps.cancel, wait).await;
                            if chat
                                .last()
                                .is_none_or(|last| last["content"] != EMPTY_REPLY_NOTICE)
                            {
                                chat.push(json!({"role":"user","content":EMPTY_REPLY_NOTICE}));
                            }
                            return Ok(RoundControl::Continue);
                        }
                        return Err(ControllerRoundError::Persist(StepFailure::provider(
                            FactoryError::new(
                                "provider ended without assistant text or tool calls",
                            ),
                        )));
                    }
                    if let Some(id) = message {
                        let now = self.deps.clock.now();
                        let event = self.end_assistant_message(&id);
                        self.emit(event)
                            .await
                            .map_err(ControllerRoundError::Direct)?;
                        self.live = None;
                        let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                        parts.push(text_part(&response, &now));
                        self.rows.push(stored_assistant(
                            &id,
                            &self.config.thread_id,
                            &self.config.resource_id,
                            &now,
                            parts,
                            Some(&response),
                            Some(assistant_metadata(
                                &self.config.model,
                                &self.config.provider,
                            )),
                        ));
                    }
                    return Ok(RoundControl::Break(ControllerEnd::Finish("complete")));
                }
                self.empty_replies = 0;
                let mid = message.unwrap_or_else(|| self.deps.ids.next_id());
                let now = self.deps.clock.now();
                let calls: Vec<_> = calls.into_values().collect();
                let call_count = calls.len();
                let mut parsed_calls = Vec::with_capacity(calls.len());
                for call in calls {
                    self.emit(json!({"type":"tool_input_end","threadId":self.config.thread_id,"toolCallId":call.id,"messageId":mid})).await.map_err(ControllerRoundError::Direct)?;
                    // `tool_batch` reports malformed arguments back to the model.
                    let args = serde_json::from_str(&call.args).unwrap_or_else(|_| json!({}));
                    parsed_calls.push((call, args));
                }
                let base = self.open.as_ref().map_or(0, |open| open.live)
                    + usize::from(!response.is_empty());
                if response.is_empty() && self.open.is_none() && self.live.is_none() {
                    let parts = parsed_calls
                        .iter()
                        .map(|(call, args)| call_part(&call.id, &call.name, args))
                        .collect();
                    self.emit(json!({"type":"message_start","message":assistant_start(&mid,&self.config.thread_id,&now,parts,assistant_metadata(&self.config.model,&self.config.provider))})).await.map_err(ControllerRoundError::Direct)?;
                    self.live = Some(mid.clone());
                } else {
                    if self.open.is_none() && self.live.is_none() {
                        self.emit(json!({"type":"message_start","message":assistant_start(&mid,&self.config.thread_id,&now,vec![empty_text_part()],assistant_metadata(&self.config.model,&self.config.provider))})).await.map_err(ControllerRoundError::Direct)?;
                        self.live = Some(mid.clone());
                    }
                    for (index, (call, args)) in parsed_calls.iter().enumerate() {
                        self.emit(json!({"type":"message_update","id":mid,"event":{"type":"part","index":base+index,"part":call_part(&call.id,&call.name,args)}})).await.map_err(ControllerRoundError::Direct)?;
                    }
                }
                let stored = if response.is_empty() {
                    Vec::new()
                } else {
                    vec![text_part(&response, &now)]
                };
                self.tool_batch(
                    chat,
                    remaining,
                    ToolBatch {
                        mid,
                        now,
                        response,
                        base,
                        call_count,
                        remaining_calls: parsed_calls.into(),
                        stored,
                        wire: Vec::new(),
                        tool_rows: Vec::new(),
                        index: 0,
                    },
                    None,
                )
                .await
            }
        }
    }

    fn begin_completion(&mut self) {
        if self.open.is_none() {
            return;
        }
        let current = self.completion_usage.take();
        match (self.carried_usage.as_mut(), current) {
            (Some(total), Some(usage)) => merge_completion_usage(total, &usage),
            (None, Some(usage)) => self.carried_usage = Some(usage),
            (_, None) => {}
        }
    }

    fn record_completion_usage(&mut self, usage: &Value) {
        self.completion_usage = Some(usage.clone());
    }

    fn end_assistant_message(&mut self, id: &str) -> Value {
        let mut event = json!({"type":"message_end","id":id});
        let mut usage = self.carried_usage.take();
        if let Some(current) = self.completion_usage.take() {
            if let Some(total) = usage.as_mut() {
                merge_completion_usage(total, &current);
            } else {
                usage = Some(current);
            }
        }
        if let Some(usage) = usage {
            event["usage"] = usage;
        }
        event
    }

    fn record_usage_anchor(&mut self, usage: &Value, message_count: usize) {
        let Some(parsed) = parse_wire_usage(usage) else {
            return;
        };
        if let Ok(through) = format!("m{message_count}").parse::<RigMessageId>() {
            self.usage_anchor = Some(RigUsageAnchor {
                usage: parsed,
                through,
            });
        }
    }

    fn may_ask_again(&mut self, remaining: &RequestBudget, limit: usize) -> bool {
        if remaining.remaining_rounds == 0 || self.empty_replies >= limit {
            return false;
        }
        self.empty_replies += 1;
        true
    }

    fn ask_again(&mut self, remaining: &RequestBudget, limit: usize) -> bool {
        if !self.may_ask_again(remaining, limit) {
            return false;
        }
        if let Some(open) = self.open.as_mut() {
            open.parts.pop();
        }
        true
    }

    async fn wait_out(&mut self, error: FactoryError, kind: &str) {
        let wait = std::time::Duration::from_secs(1 << self.empty_replies);
        tracing::warn!(kind, status = error.answered_status(), fault = %reply_fault(&error), wait_s = wait.as_secs(), model = %self.config.model, "no model output; asking again");
        self.busy = Some(error).filter(is_busy);
        pause(&self.deps.cancel, wait).await;
    }

    fn provider_cancelled(&self, error: &FactoryError) -> bool {
        self.cancelled()
            && matches!(
                error.0.as_str(),
                "chat stream cancelled" | "transport: request cancelled"
            )
    }

    fn cancelled(&self) -> bool {
        self.deps.cancel.load(Ordering::Relaxed)
    }

    async fn close_open(&mut self) -> Result<(), FactoryError> {
        if let Some(open) = self.open.take() {
            let event = self.end_assistant_message(&open.mid);
            self.emit(event).await?;
            if self.live.as_deref() == Some(open.mid.as_str()) {
                self.live = None;
            }
            let now = self.deps.clock.now();
            self.rows.push(stored_assistant(
                &open.mid,
                &self.config.thread_id,
                &self.config.resource_id,
                &now,
                open.parts,
                None,
                Some(assistant_metadata(
                    &self.config.model,
                    &self.config.provider,
                )),
            ));
        }
        if let Some(id) = self.live.take() {
            let event = self.end_assistant_message(&id);
            self.emit(event).await?;
        }
        Ok(())
    }

    async fn persist_rows(&mut self, authenticated: bool) -> Result<(), FactoryError> {
        if authenticated {
            for row in &mut self.rows {
                finalize_stored_row(row)?;
            }
        }
        self.deps.sink.save(&self.rows).await
    }

    async fn provider_error(
        &mut self,
        status: u16,
        url: &str,
        request: &Value,
        headers: &BTreeMap<String, String>,
        raw: &str,
    ) -> Result<(), FactoryError> {
        let id = self.deps.ids.next_id();
        let now = self.deps.clock.now();
        let data: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        let envelope = data.get("error");
        let message = envelope
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or(raw)
            .to_owned();
        let mut codes = Vec::new();
        for key in ["code", "type"] {
            if let Some(code) = envelope.and_then(|e| e.get(key)).and_then(Value::as_str)
                && !codes.iter().any(|known| known == code)
            {
                codes.push(code.to_owned());
            }
        }
        let retryable = is_retryable(status);
        let response_headers: serde_json::Map<String, Value> =
            headers.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        self.emit(json!({"type":"error","error":{"message":message,"name":"AI_APICallError","stack":null,"url":url,"requestBodyValues":request,"statusCode":status,"responseHeaders":response_headers,"responseBody":raw,"isRetryable":retryable,"data":data}})).await?;
        let stored = json!({"name":"AI_APICallError","message":message,"statusCode":status,"responseBody":raw,"modelId":self.config.model,"codes":codes});
        self.rows.push(stored_assistant(
            &id,
            &self.config.thread_id,
            &self.config.resource_id,
            &now,
            vec![error_part(stored, &now)],
            None,
            None,
        ));
        Ok(())
    }
}
/// Some OpenAI-compatible servers number tool calls per response (`call_0`,
/// `call_1`, ...), so an id can repeat inside one step or across steps. Each
/// call is a separate effect: give a repeated id a deterministic suffix so it
/// runs once under its own identity, keeps its own approval gate, and the
/// history sent back to the provider never pairs two results with one id.
fn unique_call_id(id: String, taken: impl Fn(&str) -> bool) -> String {
    const MAX_CALL_ID_ATTEMPTS: usize = 10_000;
    if !taken(&id) {
        return id;
    }
    for n in 2..=MAX_CALL_ID_ATTEMPTS {
        let candidate = format!("{id}~{n}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{id}~{}~{}", u64::MAX, std::process::id())
}

fn streamed_output_bytes(current: usize, added: usize) -> Result<usize, FactoryError> {
    current
        .checked_add(added)
        .filter(|total| *total <= CONTROLLER_RESPONSE_BYTES_LIMIT)
        .ok_or_else(|| {
            FactoryError::new(format!(
                "controller response exceeds {CONTROLLER_RESPONSE_BYTES_LIMIT} bytes"
            ))
        })
}

#[derive(Clone, Serialize, Deserialize)]
struct Open {
    mid: String,
    parts: Vec<Value>,
    live: usize,
}

#[derive(Clone, Serialize, Deserialize)]
struct CallAcc {
    id: String,
    name: String,
    args: String,
}

fn is_busy(error: &FactoryError) -> bool {
    error
        .answered_status()
        .is_some_and(crate::turn::retry::is_retryable)
}

fn interrupted_reply(error: &FactoryError) -> Option<&'static str> {
    [
        "JsonError: ",
        "HttpError: ",
        "TimeoutError: the streamed reply",
        "ResponseError: the reply ended before",
    ]
    .into_iter()
    .find(|prefix| error.0.starts_with(prefix))
}

async fn pause(cancel: &AtomicBool, wait: std::time::Duration) {
    let end = tokio::time::Instant::now() + wait;
    while !cancel.load(Ordering::Relaxed) && tokio::time::Instant::now() < end {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

/// What broke a reply, without the provider's words or its address.
fn reply_fault(error: &FactoryError) -> String {
    let text = error.0.as_str();
    if text.starts_with("HttpError: ") {
        if let Some(reason) = crate::providers::named_transport_failure(text) {
            return reason.to_owned();
        }
        let detail = text
            .split_once(" with message: ")
            .map_or(text, |(head, _)| head);
        let detail = redact_urls(detail);
        if detail.is_empty() {
            return "no transport reason".to_owned();
        }
        return detail.chars().take(120).collect();
    }
    let head = text
        .split(['"', '`', '\n'])
        .next()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect::<String>();
    let position = text
        .rfind(" at line ")
        .and_then(|start| text.get(start..))
        .filter(|tail| {
            tail.bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b' ')
        })
        .unwrap_or_default();
    match head.strip_suffix(position) {
        Some(_) => head,
        None => format!("{head}…{position}"),
    }
}

fn redact_urls(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((start, scheme)) = ["http://", "https://"]
        .into_iter()
        .filter_map(|scheme| rest.find(scheme).map(|index| (index, scheme)))
        .min_by_key(|(index, _)| *index)
    {
        redacted.push_str(&rest[..start]);
        let tail = &rest[start + scheme.len()..];
        let end = tail
            .find(|ch: char| ch.is_whitespace() || matches!(ch, ')' | ']' | '"' | '`'))
            .unwrap_or(tail.len());
        redacted.push_str("[url]");
        rest = &tail[end..];
    }
    redacted.push_str(rest);
    redacted
}

fn thinking_len(chunk: &Value) -> usize {
    let delta = &chunk["choices"][0]["delta"];
    ["reasoning_content", "reasoning"]
        .into_iter()
        .find_map(|key| delta[key].as_str())
        .map_or(0, str::len)
}

fn reject_refused_completion(chunk: Value) -> Result<Value, FactoryError> {
    let choice = &chunk["choices"][0];
    if choice["finish_reason"] == "content_filter"
        || choice["delta"]["refusal"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        return Err(FactoryError::new("provider refused completion"));
    }
    Ok(chunk)
}

struct StepFailure {
    name: &'static str,
    error: FactoryError,
}

impl StepFailure {
    fn provider(error: FactoryError) -> Self {
        Self {
            name: "ProviderStreamError",
            error,
        }
    }

    fn request_budget(error: FactoryError) -> Self {
        Self {
            name: "RequestBudgetError",
            error,
        }
    }

    fn arguments(error: FactoryError) -> Self {
        Self {
            name: "ToolArgumentsError",
            error,
        }
    }

    fn tool(error: FactoryError) -> Self {
        Self {
            name: "ToolRunError",
            error,
        }
    }

    fn approval(error: FactoryError) -> Self {
        Self {
            name: "ApprovalGateError",
            error,
        }
    }

    fn cancelled(error: FactoryError) -> Self {
        Self {
            name: "TurnCancelledError",
            error,
        }
    }
}

enum ControllerEnd {
    Finish(&'static str),
    BudgetExhausted,
    Detached,
}

struct AsyncControllerRounds<'turn, 'config, 'a, 'sink> {
    turn: &'turn mut AsyncTurn<'config, 'a, 'sink>,
    chat: Vec<Value>,
    remaining: RequestBudget,
    request: Value,
}

impl AsyncControllerRounds<'_, '_, '_, '_> {
    async fn transition(&mut self) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
        self.turn
            .round(&mut self.chat, &mut self.remaining, &mut self.request)
            .await
    }
}

impl round_driver::RoundDriver for AsyncControllerRounds<'_, '_, '_, '_> {
    type Output = ControllerEnd;
    type Error = ControllerRoundError;

    fn before_round(
        &mut self,
        _index: usize,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        std::future::ready(if self.turn.cancelled() {
            Err(ControllerRoundError::Persist(StepFailure::cancelled(
                FactoryError::new("controller turn cancelled"),
            )))
        } else {
            Ok(())
        })
    }

    fn round(
        &mut self,
        _index: usize,
    ) -> impl Future<Output = Result<RoundControl<Self::Output>, Self::Error>> + Send {
        self.transition()
    }
}

enum ControllerRoundError {
    Persist(StepFailure),
    Direct(FactoryError),
}

impl From<FactoryError> for ControllerRoundError {
    fn from(error: FactoryError) -> Self {
        Self::Direct(error)
    }
}

fn parse_wire_usage(usage: &Value) -> Option<RigUsage> {
    let input_tokens = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64);
    let output_tokens = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64);
    let total_tokens = usage.get("total_tokens").and_then(Value::as_u64);
    let cached_input_tokens = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .or_else(|| usage.get("cached_input_tokens"))
        .and_then(Value::as_u64);
    if input_tokens.is_none() && output_tokens.is_none() && total_tokens.is_none() {
        return None;
    }
    let mut parsed = RigUsage::new();
    parsed.input_tokens = input_tokens;
    parsed.output_tokens = output_tokens;
    parsed.total_tokens = total_tokens;
    parsed.cached_input_tokens = cached_input_tokens;
    Some(parsed)
}

#[cfg(test)]
pub(super) mod context_tests {
    use std::sync::Mutex;

    use super::*;
    use crate::turn::thread_history::{
        WIRE_TOOL_RESULT_MAX_BYTES, chat_history, estimate_wire_chat_tokens,
        evaluate_context_budget,
    };
    use rig_memory::CompactionSettings as RigCompactionSettings;

    pub(super) struct StaticIds(pub(super) usize);
    impl IdSource for StaticIds {
        fn next_id(&mut self) -> String {
            self.0 += 1;
            format!("id-{}", self.0)
        }
    }

    pub(super) struct StaticClock;
    impl Clock for StaticClock {
        fn now(&self) -> String {
            "2026-12-09T00:00:00.000Z".to_owned()
        }
    }

    pub(super) struct EmptyHistory;
    impl ThreadHistory for EmptyHistory {
        fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
            Ok(Vec::new())
        }
    }

    pub(super) struct ApproveAll;
    impl AsyncApprovalGate for ApproveAll {
        fn arm<'a>(
            &'a mut self,
            _call_id: &'a str,
            _name: &'a str,
            _args: &'a Value,
        ) -> TurnFuture<'a, Result<(), FactoryError>> {
            Box::pin(async { Ok(()) })
        }

        fn decide<'a>(
            &'a mut self,
            _call_id: &'a str,
            _name: &'a str,
            _args: &'a Value,
        ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
            Box::pin(async { Ok(ApprovalDecision::Approved) })
        }
    }

    pub(super) struct MemorySink;
    impl AsyncRowSink for MemorySink {
        fn save<'a>(&'a mut self, _rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
            Box::pin(async { Ok(()) })
        }

        fn reserve_request<'a>(
            &'a mut self,
            _logical_turn_id: &'a str,
            current: RequestBudget,
            request_tokens: usize,
        ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
            Box::pin(async move { Ok(current.after_request(request_tokens)) })
        }
    }

    pub(super) struct CaptureEvents(pub(super) Vec<Value>);
    impl AsyncEventSink for CaptureEvents {
        fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
            self.0.push(event);
            Box::pin(async { Ok(()) })
        }
    }

    pub(super) struct BigOutputTool {
        pub(super) payload: Value,
    }
    impl AsyncToolRunner for BigOutputTool {
        fn run<'a>(
            &'a mut self,
            _name: &'a str,
            _args: &'a Value,
        ) -> TurnFuture<'a, Result<Value, FactoryError>> {
            let payload = self.payload.clone();
            Box::pin(async move { Ok(payload) })
        }
    }

    pub(super) struct ScriptedProvider {
        pub(super) rounds: Vec<Vec<Value>>,
        pub(super) requests: Mutex<Vec<Value>>,
    }
    impl AsyncChatProvider for ScriptedProvider {
        fn stream<'a>(
            &'a self,
            request: &'a Value,
            _cancel: &'a CancelFlag,
        ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
            let mut requests = self.requests.lock().expect("lock requests");
            let index = requests.len();
            requests.push(request.clone());
            drop(requests);
            let chunks: Vec<Result<Value, FactoryError>> = self
                .rounds
                .get(index)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Ok)
                .collect();
            Box::pin(async move {
                Ok(AsyncChatReply::Stream(Box::pin(futures::stream::iter(
                    chunks,
                ))))
            })
        }
    }

    #[tokio::test]
    async fn wire_tool_arguments_are_canonicalized_and_oversized_tool_output_is_bounded_while_stored_row_is_full()
     {
        let noisy_stdout = format!(
            "HEAD-MARKER\n{}\nTAIL-ERROR: assertion failed",
            "x".repeat(80_000)
        );
        let full_payload = json!({
            "status": "failed",
            "exit_code": 101,
            "stdout": noisy_stdout,
            "stderr": "STDERR-TAIL: error[E0308]",
        });
        let raw_spaced_args = "{  \"b\" : 2 ,  \"a\" : [ 1 , 2 ]  }";
        let provider = ScriptedProvider {
            rounds: vec![
                vec![
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"run_cargo_test","arguments":raw_spaced_args}}]},"finish_reason":null}]}),
                    json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
                    json!({"choices":[{"delta":{},"finish_reason":null}],"usage":{"prompt_tokens":1200,"completion_tokens":40,"total_tokens":1240,"prompt_tokens_details":{"cached_tokens":900}}}),
                ],
                vec![
                    json!({"choices":[{"delta":{"content":"fixed"},"finish_reason":null}]}),
                    json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
                ],
            ],
            requests: Mutex::new(Vec::new()),
        };
        let mut ids = StaticIds(0);
        let clock = StaticClock;
        let mut tools = BigOutputTool {
            payload: full_payload.clone(),
        };
        let mut approval = ApproveAll;
        let history = EmptyHistory;
        let mut sink = MemorySink;
        let mut events = CaptureEvents(Vec::new());
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let config = TurnConfig {
            model: "test-model".to_owned(),
            provider: "test-provider".to_owned(),
            instructions: "system".to_owned(),
            logical_turn_id: "turn-1".to_owned(),
            thread_id: "thread-1".to_owned(),
            resource_id: "resource-1".to_owned(),
            tools: vec![
                json!({"type":"function","function":{"name":"run_cargo_test","description":"run tests","parameters":{"type":"object"}}}),
            ],
            max_steps: 4,
            yolo: true,
        };

        let completion = send_async_streaming(
            &config,
            "run tests",
            AsyncTurnDeps {
                provider: &provider,
                ids: &mut ids,
                clock: &clock,
                tools: &mut tools,
                approval: &mut approval,
                cancel,
                history: &history,
                sink: &mut sink,
            },
            &mut events,
        )
        .await
        .expect("turn completes");

        let requests = provider.requests.lock().expect("requests");
        assert_eq!(requests.len(), 2);
        let round2_messages = requests[1]["messages"].as_array().expect("messages array");
        let assistant_call_msg = &round2_messages[2];
        let tool_result_msg = &round2_messages[3];

        // 1. Canonicalized wire arguments match thread_history projection byte-for-byte.
        let wire_args = assistant_call_msg["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("wire arguments string");
        assert_eq!(wire_args, "{\"b\":2,\"a\":[1,2]}");

        let reprojected = chat_history(&completion.rows).expect("rows reproject");
        let reprojected_args = reprojected[1]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("reprojected arguments");
        assert_eq!(wire_args, reprojected_args);

        // 2. Wire tool result is bounded, valid JSON, keeps head+tail, and matches reprojection.
        let wire_content = tool_result_msg["content"]
            .as_str()
            .expect("wire tool result string");
        assert!(wire_content.len() <= WIRE_TOOL_RESULT_MAX_BYTES);
        let parsed_wire: Value =
            serde_json::from_str(wire_content).expect("wire tool result must stay valid JSON");
        assert_eq!(parsed_wire["status"], "failed");
        assert_eq!(parsed_wire["exit_code"], 101);
        let wire_stdout = parsed_wire["stdout"].as_str().expect("wire stdout");
        assert!(wire_stdout.contains("HEAD-MARKER"));
        assert!(wire_stdout.contains("... [truncated "));
        assert!(wire_stdout.contains("TAIL-ERROR: assertion failed"));
        assert_eq!(parsed_wire["stderr"], "STDERR-TAIL: error[E0308]");
        assert_eq!(
            wire_content,
            reprojected[2]["content"]
                .as_str()
                .expect("reprojected content"),
            "in-turn wire tool result and next-turn reprojection must be byte-identical"
        );

        // 3. Durable stored_tool_part preserves the full untruncated payload.
        let stored_assistant = &completion.rows[1];
        let stored_result = &stored_assistant["content"]["parts"][0]["toolInvocation"]["result"];
        assert_eq!(stored_result, &full_payload);
    }

    #[test]
    fn parse_wire_usage_and_anchor_drive_rig_memory_context_budgeting() {
        let usage = parse_wire_usage(&json!({
            "prompt_tokens": 50_000,
            "completion_tokens": 250,
            "total_tokens": 50_250,
            "prompt_tokens_details": {"cached_tokens": 40_000},
        }))
        .expect("parses OpenAI usage");
        assert_eq!(usage.input_tokens, Some(50_000));
        assert_eq!(usage.output_tokens, Some(250));
        assert_eq!(usage.cached_input_tokens, Some(40_000));

        let anchor = RigUsageAnchor {
            usage,
            through: "m2".parse::<RigMessageId>().expect("valid message id"),
        };
        let messages = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "first"}),
            json!({"role": "assistant", "content": "a".repeat(400)}),
        ];
        let tools = vec![json!({
            "type": "function",
            "function": {"name": "echo", "description": "echo text", "parameters": {"type": "object"}}
        })];
        let settings = RigCompactionSettings {
            enabled: true,
            reserve_tokens: 16_384,
            keep_recent_tokens: 20_000,
        };

        let report = evaluate_context_budget(&messages, &tools, 64_000, settings, Some(anchor));
        assert_eq!(report.anchored_input_tokens, Some(50_000));
        // Anchored estimate = 50_000 reported + heuristic count of trailing message[2] (100 + 4).
        assert_eq!(report.estimated_tokens, 50_104);
        assert!(report.should_compact);

        let unanchored = estimate_wire_chat_tokens(&messages, &tools);
        assert!(unanchored > 100);
        let unanchored_report = evaluate_context_budget(&messages, &tools, 64_000, settings, None);
        assert_eq!(unanchored_report.anchored_input_tokens, None);
        assert_eq!(unanchored_report.estimated_tokens, unanchored);
        assert!(!unanchored_report.should_compact);
    }
}

#[cfg(test)]
mod budget_tests;

#[cfg(test)]
mod sim_tests;
