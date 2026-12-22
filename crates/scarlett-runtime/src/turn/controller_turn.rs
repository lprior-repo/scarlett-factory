use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, CancelFlag, build_chat_request, parse_chunk,
    usage_report,
};
pub use crate::turn::controller_chat::TurnFuture;
use std::future::Future;

use futures::StreamExt;
use crate::turn::controller_rows::finalize_stored_row;
use crate::turn::controller_rows::{
    UserSignal, assistant_metadata, assistant_start, call_part, denied_tool_part, empty_text_part,
    denied_call_part, error_part, result_part, step_start_part, stored_assistant, stored_tool_part,
    text_part,
};
use crate::turn::retry::is_retryable;
use crate::turn::round_driver::{self, RoundControl};
use crate::turn::thread_history::ThreadHistory;

pub use crate::turn::controller_rows::{AuthenticatedTurn, AuthorId};

const CONTROLLER_REQUEST_TOKEN_BUDGET: usize = 131_072;
const REQUEST_BYTES_PER_ESTIMATED_TOKEN: usize = 3;
const CONTROLLER_RESPONSE_BYTES_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
            Self::Unavailable => Some("saved tool permissions are unavailable; tool was not executed"),
            _ => None,
        }
    }
}

pub trait AsyncToolRunner: Send {
    fn tool_permission<'a>(&'a mut self, _name: &'a str) -> TurnFuture<'a, ToolPermission> {
        Box::pin(async { ToolPermission::Default })
    }

    fn run<'a>(&'a mut self, name: &'a str, args: &'a Value) -> TurnFuture<'a, Result<Value, FactoryError>>;

    fn interactive<'a>(&'a mut self, _name: &'a str, _args: &'a Value) -> TurnFuture<'a, Option<InteractiveTool>> {
        Box::pin(async { None })
    }

    fn resume_interactive<'a>(&'a mut self, _name: &'a str, _payload: Value, answer: Value) -> TurnFuture<'a, Value> {
        Box::pin(async move { answer })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApprovalDecision {
    Approved,
    Denied { reason: String },
    Detached,
}

pub trait AsyncApprovalGate: Send {
    fn arm_interactive(&mut self, _call: &str, _name: &str) -> Result<String, FactoryError> {
        Err(FactoryError::new("interactive gate unavailable"))
    }

    fn await_interactive<'a>(&'a mut self, _call: &'a str) -> TurnFuture<'a, Result<Option<Value>, FactoryError>> {
        Box::pin(async { Err(FactoryError::new("interactive gate unavailable")) })
    }

    fn arm<'a>(&'a mut self, call_id: &'a str, name: &'a str, args: &'a Value) -> TurnFuture<'a, Result<(), FactoryError>>;

    fn decide<'a>(&'a mut self, call_id: &'a str, name: &'a str, args: &'a Value) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>>;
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
    Aborted,
    ProviderError,
    Detached,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnCompletion {
    pub rows: Vec<Value>,
    pub terminal: TurnTerminalReason,
}

#[derive(Clone, Debug, PartialEq)]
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
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools: None,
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
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools: Some(allowed_tools),
    }
    .run(text, None, None)
    .await
}

pub async fn send_authenticated_async_streaming<'a>(
    config: &'a TurnConfig,
    text: &str,
    authenticated: AuthenticatedTurn<'_>,
    deps: AsyncTurnDeps<'a>,
    emit: &'a mut dyn AsyncEventSink,
) -> Result<TurnCompletion, FactoryError> {
    AsyncTurn {
        config,
        deps,
        emit,
        rows: Vec::new(),
        output_bytes: 0,
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools: None,
    }
    .run(text, Some(authenticated), None)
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
        live: None,
        open: None,
        call_ids: BTreeSet::new(),
        permitted_tools,
    }
    .run(text, None, Some(signal))
    .await
}


struct AsyncTurn<'a, 'sink> {
    config: &'a TurnConfig,
    deps: AsyncTurnDeps<'a>,
    emit: &'sink mut dyn AsyncEventSink,
    rows: Vec<Value>,
    output_bytes: usize,
    live: Option<String>,
    open: Option<Open>,
    call_ids: BTreeSet<String>,
    permitted_tools: Option<&'a BTreeSet<String>>,
}

impl AsyncTurn<'_, '_> {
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
            Some(signal) => UserSignal::with_signal(signal.id, text, signal.created_at, signal.payload),
            None => {
                id = self.deps.ids.next_id();
                created_at = self.deps.clock.now();
                UserSignal::new(&id, text, &created_at, authenticated)
            }
        };
        if signal.is_none() {
            self.rows.push(user.row(&self.config.thread_id, &self.config.resource_id));
        }
        self.emit(json!({"type":"agent_start"})).await?;
        self.emit(json!({"type":"message_start","message":user.start()})).await?;
        self.emit(json!({"type":"message_end","id":user.id()})).await?;
        let mut chat = vec![json!({"role":"system","content":self.config.instructions})];
        chat.extend(self.deps.history.prompt_messages()?);
        chat.push(json!({"role":"user","content":text}));
        let max_steps = self.config.max_steps;
        let request = build_chat_request(&self.config.model, &[], &self.config.tools);
        let mut rounds = AsyncControllerRounds {
            turn: &mut self,
            chat,
            remaining: RequestBudget {
                remaining_tokens: CONTROLLER_REQUEST_TOKEN_BUDGET,
                remaining_rounds: max_steps,
            },
            request,
        };
        let result = round_driver::drive(&mut rounds, max_steps).await;
        let terminal = match result {
            Err(ControllerRoundError::Persist(failure)) if failure.name == "TurnCancelledError" => TurnTerminalReason::Aborted,
            Err(ControllerRoundError::Persist(failure)) => {
                let turn = &mut rounds.turn;
                let now = turn.deps.clock.now();
                if let Some(open) = turn.open.take() {
                    turn.emit(json!({"type":"message_end","id":open.mid})).await?;
                    turn.rows.push(stored_assistant(&open.mid,&turn.config.thread_id,&turn.config.resource_id,&now,open.parts,None,Some(assistant_metadata(&turn.config.model,&turn.config.provider))));
                }
                if let Some(id) = turn.live.take() {
                    turn.emit(json!({"type":"message_end","id":id})).await?;
                }
                let id = turn.deps.ids.next_id();
                turn.rows.push(stored_assistant(
                    &id,
                    &turn.config.thread_id,
                    &turn.config.resource_id,
                    &now,
                    vec![error_part(json!({"name":failure.name}), &now)],
                    None,
                    Some(assistant_metadata(&turn.config.model, &turn.config.provider)),
                ));
                turn.persist_rows(authenticated.is_some()).await?;
                return Err(failure.error);
            }
            Err(ControllerRoundError::Direct(error)) => return Err(error),
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish("complete"))) => TurnTerminalReason::Complete,
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish("aborted"))) => TurnTerminalReason::Aborted,
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish("error"))) => TurnTerminalReason::ProviderError,
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Finish(_))) => TurnTerminalReason::Complete,
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::BudgetExhausted))
            | Ok(round_driver::DriveOutcome::LimitReached) => TurnTerminalReason::BudgetExhausted,
            Ok(round_driver::DriveOutcome::Stopped(ControllerEnd::Detached)) => TurnTerminalReason::Detached,
        };
        rounds.turn.close_open().await?;
        rounds.turn.persist_rows(authenticated.is_some()).await?;
        rounds.turn.emit(json!({"type":"agent_end","reason":match terminal {
            TurnTerminalReason::Complete => "complete",
            TurnTerminalReason::BudgetExhausted => "budget_exhausted",
            TurnTerminalReason::Aborted => "aborted",
            TurnTerminalReason::ProviderError => "error",
            TurnTerminalReason::Detached => "detached",
        }})).await?;
        let mut rows = std::mem::take(&mut rounds.turn.rows);
        if signal.is_some() {
            rows.insert(0, user.row(&rounds.turn.config.thread_id, &rounds.turn.config.resource_id));
        }
        Ok(TurnCompletion {
            rows,
            terminal,
        })
    }

    async fn round(
        &mut self,
        chat: &mut Vec<Value>,
        remaining: &mut RequestBudget,
        request: &mut Value,
    ) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
        if self.cancelled() {
            return Err(ControllerRoundError::Persist(StepFailure::cancelled(FactoryError::new("controller turn cancelled"))));
        }
        request["messages"] = Value::Array(std::mem::take(chat));
        let bytes = crate::turn::thread_history::serialized_size(request).map_err(ControllerRoundError::Direct)?;
        let budget = self.deps.sink.reserve_request(
            &self.config.logical_turn_id,
            *remaining,
            estimated_request_tokens(bytes),
        ).await.map_err(|error| ControllerRoundError::Persist(StepFailure::request_budget(error)))?;
        let Some(budget) = budget else { return Ok(RoundControl::Break(ControllerEnd::BudgetExhausted)); };
        *remaining = budget;
        let reply = self.deps.provider.stream(request, &self.deps.cancel).await;
        if let Ok(AsyncChatReply::Stream(_)) = &reply {
            let Value::Array(messages) = request["messages"].take() else {
                return Err(ControllerRoundError::Direct(FactoryError::new("missing controller messages")));
            };
            *chat = messages;
        }
        match reply {
            Err(error) if self.provider_cancelled(&error) => Ok(RoundControl::Break(ControllerEnd::Finish("aborted"))),
            Err(error) => Err(ControllerRoundError::Persist(StepFailure::provider(error))),
            Ok(AsyncChatReply::Status { status, url, headers, body }) => {
                self.provider_error(status, &url, request, &headers, &body).await.map_err(ControllerRoundError::Direct)?;
                Ok(RoundControl::Break(ControllerEnd::Finish("error")))
            }
            Ok(AsyncChatReply::Stream(mut chunks)) => {
                let mut response = String::new();
                let mut calls: BTreeMap<u64, CallAcc> = BTreeMap::new();
                let mut message: Option<String> = self.open.as_ref().map(|open| open.mid.clone());
                let mut text_part_started = false;
                if let Some(open) = self.open.as_mut() {
                    open.parts.push(json!({"type":"step-start","createdAt":self.deps.clock.now(),"model":format!("{}/{}",self.config.provider,self.config.model)}));
                }
                while let Some(item) = chunks.next().await {
                    let chunk = match item.and_then(reject_refused_completion) {
                        Ok(chunk) => chunk,
                        Err(error) if self.provider_cancelled(&error) => break,
                        Err(error) => {
                            return Err(ControllerRoundError::Persist(StepFailure::provider(error)));
                        }
                    };
                    if let Some(usage) = usage_report(&chunk) {
                        self.emit(json!({"type":"usage","usage":usage})).await.map_err(ControllerRoundError::Direct)?;
                        if self.cancelled() { break; }
                        continue;
                    }
                    let delta = parse_chunk(&chunk).map_err(StepFailure::provider).map_err(ControllerRoundError::Persist)?;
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
                        let acc = match calls.entry(call.index) {
                            Entry::Occupied(entry) => entry.into_mut(),
                            Entry::Vacant(entry) => {
                                let (Some(id), Some(name)) = (call.id, call.name) else { return Err(ControllerRoundError::Persist(StepFailure::arguments(FactoryError::new("tool call delta has no id or name")))); };
                                self.emit(json!({"type":"tool_input_start","threadId":self.config.thread_id,"toolCallId":id,"toolName":name,"messageId":mid})).await.map_err(ControllerRoundError::Direct)?;
                                entry.insert(CallAcc { id, name, args: String::new() })
                            }
                        };
                        if let Some(fragment) = call.arguments.filter(|fragment| !fragment.is_empty()) {
                            self.output_bytes = streamed_output_bytes(self.output_bytes, fragment.len())
                                .map_err(StepFailure::provider)
                                .map_err(ControllerRoundError::Persist)?;
                            acc.args.push_str(&fragment);
                            self.emit(json!({"type":"tool_input_delta","threadId":self.config.thread_id,"toolCallId":acc.id,"argsTextDelta":fragment,"toolName":acc.name,"messageId":mid})).await.map_err(ControllerRoundError::Direct)?;
                        }
                    }
                    if self.cancelled() { break; }
                }
                if self.cancelled() {
                    let now = self.deps.clock.now();
                    if let Some(partial) = message {
                        if let Some(id) = self.live.take() {
                            self.emit(json!({"type":"message_end","id":id})).await.map_err(ControllerRoundError::Direct)?;
                        }
                        let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                        if !response.is_empty() { parts.push(text_part(&response, &now)); }
                        if !parts.is_empty() {
                            let row = stored_assistant(&partial,&self.config.thread_id,&self.config.resource_id,&now,parts,(!response.is_empty()).then_some(response.as_str()),Some(assistant_metadata(&self.config.model,&self.config.provider)));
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
                                self.emit(json!({"type":"message_end","id":id})).await.map_err(ControllerRoundError::Direct)?;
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
                                    Some(assistant_metadata(&self.config.model, &self.config.provider)),
                                ));
                            }
                            chat.push(json!({"role":"assistant","content":response}));
                        } else {
                            self.close_open().await.map_err(ControllerRoundError::Direct)?;
                        }
                        for (text, metadata) in pending {
                            let id = self.deps.ids.next_id();
                            let now = self.deps.clock.now();
                            let signal = UserSignal::with_signal(&id, &text, &now, &metadata);
                            self.emit(json!({"type":"message_start","message":signal.start()})).await.map_err(ControllerRoundError::Direct)?;
                            self.emit(json!({"type":"message_end","id":id})).await.map_err(ControllerRoundError::Direct)?;
                            self.rows.push(signal.row(&self.config.thread_id, &self.config.resource_id));
                            chat.push(json!({"role":"user","content":text}));
                        }
                        return Ok(RoundControl::Continue);
                    }
                    if response.is_empty() {
                        return Err(ControllerRoundError::Persist(StepFailure::provider(
                            FactoryError::new("provider ended without assistant text or tool calls"),
                        )));
                    }
                    if let Some(id) = message {
                        let now = self.deps.clock.now();
                        self.emit(json!({"type":"message_end","id":id})).await.map_err(ControllerRoundError::Direct)?;
                        self.live = None;
                        let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                        parts.push(text_part(&response,&now));
                        self.rows.push(stored_assistant(&id,&self.config.thread_id,&self.config.resource_id,&now,parts,Some(&response),Some(assistant_metadata(&self.config.model,&self.config.provider))));
                    }
                    return Ok(RoundControl::Break(ControllerEnd::Finish("complete")));
                }
                let mid = message.unwrap_or_else(|| self.deps.ids.next_id());
                let now = self.deps.clock.now();
                let calls: Vec<_> = calls.into_values().collect();
                let call_count = calls.len();
                let mut parsed_calls = Vec::with_capacity(calls.len());
                for call in calls {
                    self.emit(json!({"type":"tool_input_end","threadId":self.config.thread_id,"toolCallId":call.id,"messageId":mid})).await.map_err(ControllerRoundError::Direct)?;
                    let args = serde_json::from_str(&call.args).map_err(|error| {
                        ControllerRoundError::Persist(StepFailure::arguments(FactoryError::new(format!("tool call arguments are not JSON: {error}"))))
                    })?;
                    parsed_calls.push((call, args));
                }
                let base = self.open.as_ref().map_or(0, |open| open.live) + usize::from(!response.is_empty());
                if response.is_empty() && self.open.is_none() && self.live.is_none() {
                    let parts = parsed_calls.iter().map(|(call, args)| call_part(&call.id, &call.name, args)).collect();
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
                let mut stored = Vec::new();
                if !response.is_empty() { stored.push(text_part(&response,&now)); }
                let mut wire = Vec::new();
                let mut tool_rows = Vec::new();
                for (call_index, (call, args)) in parsed_calls.into_iter().enumerate() {
                    let repeated_call = !self.call_ids.insert(call.id.clone());
                    let role_denied = self.permitted_tools.as_ref().is_some_and(|allowed| !allowed.contains(&call.name));
                    let permission = if role_denied { ToolPermission::Deny } else {
                        self.deps.tools.tool_permission(&call.name).await
                    };
                    let denied_reason = if role_denied {
                        Some("tool is not permitted for this role")
                    } else {
                        permission.blocked_reason()
                    };
                    let mut denied_reason = denied_reason;
                    self.emit(json!({"type":"tool_start","threadId":self.config.thread_id,"toolCallId":call.id,"toolName":call.name,"args":args})).await.map_err(ControllerRoundError::Direct)?;
                    let interactive = if denied_reason.is_some() || self.cancelled() {
                        None
                    } else {
                        match self.deps.tools.interactive(&call.name, &args).await {
                            Some(InteractiveTool::Result(value)) => Some(value),
                            Some(InteractiveTool::Suspend(_)) if repeated_call => {
                                Some(json!({"isError":true,"content":"This suspension tool call ID was already used in this run."}))
                            }
                            Some(InteractiveTool::Suspend(payload)) => {
                                let run = self.deps.approval.arm_interactive(&call.id, &call.name)
                                    .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
                                if !self.cancelled() {
                                    self.emit(json!({
                                        "type":"tool_suspended", "threadId":self.config.thread_id,
                                        "runId":run, "toolCallId":call.id, "toolName":call.name,
                                        "args":args, "suspendPayload":payload,
                                    })).await.map_err(ControllerRoundError::Direct)?;
                                }
                                let answer = self.deps.approval.await_interactive(&call.id).await
                                    .map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
                                if let Some(answer) = answer.filter(|_| !self.cancelled()) {
                                    if let Some(reason) = self.deps.tools.tool_permission(&call.name).await.blocked_reason() {
                                        denied_reason = Some(reason);
                                        None
                                    } else if !self.cancelled() {
                                        Some(self.deps.tools.resume_interactive(&call.name, payload, answer).await)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            }
                            None => None,
                        }
                    };
                    let decision = if interactive.is_some() || self.cancelled() {
                        Ok(ApprovalDecision::Approved)
                    } else if let Some(reason) = denied_reason {
                        Ok(ApprovalDecision::Denied { reason: reason.to_owned() })
                    } else if permission == ToolPermission::Allow ||
                        (permission == ToolPermission::Default && self.config.yolo && call.name != "factory_publish") {
                        Ok(ApprovalDecision::Approved)
                    } else {
                        self.deps.approval.arm(&call.id,&call.name,&args).await.map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))?;
                        self.emit(json!({"type":"tool_approval_required","threadId":self.config.thread_id,"toolCallId":call.id,"toolName":call.name,"args":args})).await.map_err(ControllerRoundError::Direct)?;
                        match self.deps.approval.decide(&call.id,&call.name,&args).await {
                            Ok(ApprovalDecision::Approved) if !self.cancelled() => {
                                if let Some(reason) = self.deps.tools.tool_permission(&call.name).await.blocked_reason() {
                                    Ok(ApprovalDecision::Denied { reason: reason.to_owned() })
                                } else {
                                    Ok(ApprovalDecision::Approved)
                                }
                            }
                            decision => decision,
                        }
                    };
                    if self.cancelled() {
                        let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                        parts.append(&mut stored);
                        if !parts.is_empty() {
                            self.rows.push(stored_assistant(&mid,&self.config.thread_id,&self.config.resource_id,&now,parts,(!response.is_empty()).then_some(response.as_str()),Some(assistant_metadata(&self.config.model,&self.config.provider))));
                        }
                        if let Some(id) = self.live.take() {
                            self.emit(json!({"type":"message_end","id":id})).await.map_err(ControllerRoundError::Direct)?;
                        }
                        return Ok(RoundControl::Break(ControllerEnd::Finish("aborted")));
                    }
                    let (result, is_denied) = if let Some(value) = interactive {
                        (value, false)
                    } else { match decision.map_err(|error| ControllerRoundError::Persist(StepFailure::approval(error)))? {
                        ApprovalDecision::Denied { reason } => (Value::String(reason), true),
                        ApprovalDecision::Detached => return Ok(RoundControl::Break(ControllerEnd::Detached)),
                        ApprovalDecision::Approved => {
                            let result = match self.deps.tools.run(&call.name,&args).await {
                                Ok(result) => result,
                                Err(error) => {
                                    let mut prefix = self.open.take().map(|open| open.parts).unwrap_or_default();
                                    prefix.extend(std::mem::take(&mut stored));
                                    if !prefix.is_empty() {
                                        self.rows.push(stored_assistant(&mid,&self.config.thread_id,&self.config.resource_id,&now,prefix,(!response.is_empty()).then_some(response.as_str()),Some(assistant_metadata(&self.config.model,&self.config.provider))));
                                    }
                                    return Err(ControllerRoundError::Persist(StepFailure::tool(error)));
                                }
                            };
                            (result, false)
                        }
                    }};
                    let part = if is_denied {
                        denied_call_part(&call.id,&call.name,&args,result.as_str().unwrap_or("tool denied"))
                    } else {
                        result_part(&call.id,&call.name,&args,&result)
                    };
                    self.emit(json!({"type":"message_update","id":mid,"event":{"type":"part","index":base+call_index,"part":part}})).await.map_err(ControllerRoundError::Direct)?;
                    let mut tool_end = json!({"type":"tool_end","threadId":self.config.thread_id,"toolCallId":call.id,"result":result,"isError":result["isError"] == true});
                    if is_denied { tool_end["denied"] = json!(true); }
                    self.emit(tool_end).await.map_err(ControllerRoundError::Direct)?;
                    if is_denied {
                        stored.push(denied_tool_part(&call.id,&call.name,&args,result.as_str().unwrap_or("tool denied"),&now));
                    } else {
                        stored.push(stored_tool_part(&call.id,&call.name,&args,&result,&now,!self.config.yolo));
                    }
                    let wire_result = if is_denied {
                        result.as_str().unwrap_or("tool denied").to_owned()
                    } else {
                        result.to_string()
                    };
                    tool_rows.push(json!({"role":"tool","tool_call_id":call.id,"content":wire_result}));
                    wire.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.args}}));
                    if self.cancelled() {
                        let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                        parts.extend(stored);
                        let row = stored_assistant(
                            &mid,
                            &self.config.thread_id,
                            &self.config.resource_id,
                            &now,
                            parts,
                            (!response.is_empty()).then_some(response.as_str()),
                            Some(assistant_metadata(&self.config.model, &self.config.provider)),
                        );
                        self.rows.push(row);
                        self.emit(json!({"type":"message_end","id":mid})).await.map_err(ControllerRoundError::Direct)?;
                        self.live = None;
                        return Ok(RoundControl::Break(ControllerEnd::Finish("aborted")));
                    }
                }
                if self.config.yolo {
                    let mut parts = self.open.take().map(|open| open.parts).unwrap_or_default();
                    parts.extend(stored);
                    self.open = Some(Open { mid: mid.clone(), parts, live: base + call_count });
                } else {
                    self.emit(json!({"type":"message_end","id":mid})).await.map_err(ControllerRoundError::Direct)?;
                    self.live = None;
                    stored.push(step_start_part(&now));
                    self.rows.push(stored_assistant(&mid,&self.config.thread_id,&self.config.resource_id,&now,stored,(!response.is_empty()).then_some(response.as_str()),Some(json!({"modelId":self.config.model,"provider":self.config.provider,"scarlett":{"responseBoundary":true}}))));
                }
                chat.push(json!({"role":"assistant","content":(!response.is_empty()).then_some(response),"tool_calls":wire}));
                chat.extend(tool_rows);
                Ok(RoundControl::Continue)
            }
        }
    }
    fn provider_cancelled(&self, error: &FactoryError) -> bool {
        self.cancelled() && matches!(error.0.as_str(), "chat stream cancelled" | "transport: request cancelled")
    }

    fn cancelled(&self) -> bool {
        self.deps.cancel.load(Ordering::Relaxed)
    }

    async fn close_open(&mut self) -> Result<(), FactoryError> {
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        self.emit(json!({"type":"message_end","id":open.mid})).await?;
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
            Some(assistant_metadata(&self.config.model, &self.config.provider)),
        ));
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
        let message = envelope.and_then(|e| e.get("message")).and_then(Value::as_str).unwrap_or(raw).to_owned();
        let mut codes = Vec::new();
        for key in ["code", "type"] {
            if let Some(code) = envelope.and_then(|e| e.get(key)).and_then(Value::as_str)
                && !codes.iter().any(|known| known == code)
            { codes.push(code.to_owned()); }
        }
        let retryable = is_retryable(status);
        let response_headers: serde_json::Map<String, Value> = headers.iter().map(|(k,v)|(k.clone(),json!(v))).collect();
        self.emit(json!({"type":"error","error":{"message":message,"name":"AI_APICallError","stack":null,"url":url,"requestBodyValues":request,"statusCode":status,"responseHeaders":response_headers,"responseBody":raw,"isRetryable":retryable,"data":data}})).await?;
        let stored = json!({"name":"AI_APICallError","message":message,"statusCode":status,"responseBody":raw,"modelId":self.config.model,"codes":codes});
        self.rows.push(stored_assistant(&id,&self.config.thread_id,&self.config.resource_id,&now,vec![error_part(stored,&now)],None,None));
        Ok(())
    }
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

struct Open {
    mid: String,
    parts: Vec<Value>,
    live: usize,
}

struct CallAcc {
    id: String,
    name: String,
    args: String,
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

struct AsyncControllerRounds<'turn, 'a, 'sink> {
    turn: &'turn mut AsyncTurn<'a, 'sink>,
    chat: Vec<Value>,
    remaining: RequestBudget,
    request: Value,
}

impl AsyncControllerRounds<'_, '_, '_> {
    async fn transition(&mut self) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
        self.turn.round(&mut self.chat, &mut self.remaining, &mut self.request).await
    }
}

impl round_driver::RoundDriver for AsyncControllerRounds<'_, '_, '_> {
    type Output = ControllerEnd;
    type Error = ControllerRoundError;

    fn before_round(&mut self, _index: usize) -> impl Future<Output = Result<(), Self::Error>> + Send {
        std::future::ready(if self.turn.cancelled() {
            Err(ControllerRoundError::Persist(StepFailure::cancelled(FactoryError::new("controller turn cancelled"))))
        } else { Ok(()) })
    }

    fn round(&mut self, _index: usize) -> impl Future<Output = Result<RoundControl<Self::Output>, Self::Error>> + Send {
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

#[cfg(test)]
mod budget_tests;
