use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::controller_chat::{
    CancelFlag, ChatProvider, ChatReply, ChunkDelta, build_chat_request, parse_chunk, usage_report,
};
use crate::turn::controller_rows::finalize_stored_row;
use crate::turn::controller_rows::{
    UserSignal, assistant_metadata, assistant_start, call_part, denied_call_part, denied_tool_part,
    empty_text_part, error_part, result_part, step_start_part, stored_assistant, stored_tool_part,
    text_part,
};
use crate::turn::retry::is_retryable;
use crate::turn::round_driver::{self, RoundControl};
use crate::turn::thread_history::ThreadHistory;

pub use crate::turn::controller_rows::{AuthenticatedTurn, AuthorId};

const CONTROLLER_REQUEST_TOKEN_BUDGET: usize = 131_072;
const REQUEST_BYTES_PER_ESTIMATED_TOKEN: usize = 3;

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

pub trait IdSource {
    fn next_id(&mut self) -> String;
}

pub trait Clock {
    fn now(&self) -> String;
}

pub trait ToolRunner {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum ApprovalDecision {
    Approved,
    Denied { reason: String },
    Detached,
}

pub trait ApprovalGate {
    fn arm(&mut self, _call_id: &str, _name: &str, _args: &Value) -> Result<(), FactoryError> {
        Ok(())
    }

    fn decide(
        &mut self,
        call_id: &str,
        name: &str,
        args: &Value,
    ) -> Result<ApprovalDecision, FactoryError>;
}

struct CallDone {
    stored: Value,
    wire: String,
}

pub trait RowSink {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError>;

    fn reserve_request(
        &mut self,
        _logical_turn_id: &str,
        current: RequestBudget,
        request_tokens: usize,
    ) -> Result<Option<RequestBudget>, FactoryError> {
        Ok(current.after_request(request_tokens))
    }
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

pub struct TurnDeps<'a> {
    pub provider: &'a dyn ChatProvider,
    pub ids: &'a mut dyn IdSource,
    pub clock: &'a dyn Clock,
    pub tools: &'a mut dyn ToolRunner,
    pub approval: &'a mut dyn ApprovalGate,
    pub cancel: CancelFlag,
    pub history: &'a dyn ThreadHistory,
    pub sink: &'a mut dyn RowSink,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnRecord {
    pub events: Vec<Value>,
    pub rows: Vec<Value>,
}

pub fn send<'a>(
    config: &'a TurnConfig,
    text: &str,
    deps: TurnDeps<'a>,
) -> Result<TurnRecord, FactoryError> {
    let mut events = Vec::new();
    let rows = send_streaming(config, text, deps, &mut |event| events.push(event))?;
    Ok(TurnRecord { events, rows })
}

pub fn send_streaming<'a>(
    config: &'a TurnConfig,
    text: &str,
    deps: TurnDeps<'a>,
    emit: &mut dyn FnMut(Value),
) -> Result<Vec<Value>, FactoryError> {
    stream_turn(config, text, None, deps, emit)
}

pub fn send_role_streaming<'a>(
    config: &'a TurnConfig,
    text: &str,
    allowed_tools: &'a BTreeSet<String>,
    deps: TurnDeps<'a>,
    emit: &mut dyn FnMut(Value),
) -> Result<Vec<Value>, FactoryError> {
    stream_turn_with_permissions(config, text, None, deps, emit, Some(allowed_tools))
}

pub fn send_authenticated_streaming<'a>(
    config: &'a TurnConfig,
    text: &str,
    authenticated: AuthenticatedTurn<'_>,
    deps: TurnDeps<'a>,
    emit: &mut dyn FnMut(Value),
) -> Result<Vec<Value>, FactoryError> {
    stream_turn(config, text, Some(authenticated), deps, emit)
}

fn stream_turn<'a>(
    config: &'a TurnConfig,
    text: &str,
    authenticated: Option<AuthenticatedTurn<'_>>,
    deps: TurnDeps<'a>,
    emit: &mut dyn FnMut(Value),
) -> Result<Vec<Value>, FactoryError> {
    stream_turn_with_permissions(config, text, authenticated, deps, emit, None)
}

fn stream_turn_with_permissions<'a>(
    config: &'a TurnConfig,
    text: &str,
    authenticated: Option<AuthenticatedTurn<'_>>,
    deps: TurnDeps<'a>,
    emit: &mut dyn FnMut(Value),
    permitted_tools: Option<&'a BTreeSet<String>>,
) -> Result<Vec<Value>, FactoryError> {
    Turn {
        config,
        deps,
        emit,
        rows: Vec::new(),
        open: None,
        live: None,
        permitted_tools,
    }
    .run(text, authenticated)
}

struct CallAcc {
    id: String,
    name: String,
    args: String,
}

struct ReadyCall {
    id: String,
    name: String,
    raw_args: String,
    args: Value,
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

enum Next {
    Tools,
    Finish(&'static str),
    Detached,
    ProviderFailure(FactoryError),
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

struct Turn<'a, 'sink> {
    config: &'a TurnConfig,
    deps: TurnDeps<'a>,
    emit: &'sink mut dyn FnMut(Value),
    rows: Vec<Value>,
    open: Option<Open>,
    live: Option<String>,
    permitted_tools: Option<&'a BTreeSet<String>>,
}

enum ControllerEnd {
    Finish(&'static str),
    BudgetExhausted,
    Detached,
}

struct ControllerRounds<'turn, 'a, 'sink> {
    turn: &'turn mut Turn<'a, 'sink>,
    chat: Vec<Value>,
    remaining: RequestBudget,
    request: Value,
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

struct Open {
    mid: String,
    parts: Vec<Value>,
    live: usize,
}

fn controller_round(
    state: &mut ControllerRounds<'_, '_, '_>,
    _: usize,
) -> Result<RoundControl<ControllerEnd>, ControllerRoundError> {
    state.request["messages"] = Value::Array(std::mem::take(&mut state.chat));
    let serialized_bytes = crate::turn::thread_history::serialized_size(&state.request)
        .map_err(ControllerRoundError::Direct)?;
    let request_tokens = estimated_request_tokens(serialized_bytes);
    let Some(remaining) = state
        .turn
        .deps
        .sink
        .reserve_request(
            &state.turn.config.logical_turn_id,
            state.remaining,
            request_tokens,
        )
        .map_err(|error| ControllerRoundError::Persist(StepFailure::request_budget(error)))?
    else {
        return Ok(RoundControl::Break(ControllerEnd::BudgetExhausted));
    };
    state.remaining = remaining;
    let reply = state
        .turn
        .deps
        .provider
        .stream(&state.request, &state.turn.deps.cancel);
    if let Ok(ChatReply::Stream(_)) = &reply {
        let Value::Array(messages) = state.request["messages"].take() else {
            return Err(ControllerRoundError::Direct(FactoryError::new(
                "missing controller messages",
            )));
        };
        state.chat = messages;
    }
    match reply {
        Err(error) => Err(ControllerRoundError::Persist(StepFailure::provider(error))),
        Ok(ChatReply::Status {
            status,
            url,
            headers,
            body,
        }) => {
            state
                .turn
                .provider_error(status, &url, &state.request, &headers, &body);
            Ok(RoundControl::Break(ControllerEnd::Finish("error")))
        }
        Ok(ChatReply::Stream(chunks)) => match state.turn.step(chunks, &mut state.chat) {
            Err(failure) => Err(ControllerRoundError::Persist(failure)),
            Ok(Next::ProviderFailure(error)) => {
                Err(ControllerRoundError::Persist(StepFailure::provider(error)))
            }
            Ok(Next::Tools) => Ok(RoundControl::Continue),
            Ok(Next::Finish(reason)) => Ok(RoundControl::Break(ControllerEnd::Finish(reason))),
            Ok(Next::Detached) => Ok(RoundControl::Break(ControllerEnd::Detached)),
        },
    }
}

impl round_driver::RoundDriver for ControllerRounds<'_, '_, '_> {
    type Output = ControllerEnd;
    type Error = ControllerRoundError;

    fn round(
        &mut self,
        index: usize,
    ) -> impl Future<Output = Result<RoundControl<Self::Output>, Self::Error>> {
        std::future::ready(controller_round(self, index))
    }
}

impl Turn<'_, '_> {
    fn start_user(&mut self, text: &str, authenticated: Option<AuthenticatedTurn<'_>>) {
        let user_id = self.deps.ids.next_id();
        let now = self.now();
        let signal = UserSignal::new(&user_id, text, &now, authenticated);
        (self.emit)(json!({"type": "agent_start"}));
        (self.emit)(json!({"type": "message_start", "message": signal.start()}));
        (self.emit)(json!({"type": "message_end", "id": user_id}));
        self.rows
            .push(signal.row(&self.config.thread_id, &self.config.resource_id));
    }

    fn run(
        mut self,
        text: &str,
        authenticated: Option<AuthenticatedTurn<'_>>,
    ) -> Result<Vec<Value>, FactoryError> {
        if self.config.logical_turn_id.is_empty()
            || self.config.logical_turn_id.len() > 256
            || self.config.logical_turn_id.contains('\0')
        {
            return Err(FactoryError::new("controller logical turn id is invalid"));
        }
        self.start_user(text, authenticated);
        let mut chat = vec![json!({"role": "system", "content": self.config.instructions})];
        chat.extend(self.deps.history.prompt_messages()?);
        chat.push(json!({"role": "user", "content": text}));
        let max_steps = self.config.max_steps;
        let mut rounds = ControllerRounds {
            request: build_chat_request(&self.config.model, &[], &self.config.tools),
            turn: &mut self,
            chat,
            remaining: RequestBudget {
                remaining_tokens: CONTROLLER_REQUEST_TOKEN_BUDGET,
                remaining_rounds: max_steps,
            },
        };
        let authenticated = authenticated.is_some();
        let result = futures_executor::block_on(round_driver::drive(&mut rounds, max_steps));
        let reason = match result {
            Err(ControllerRoundError::Persist(failure)) => {
                return rounds.turn.persist_turn_failure(failure, authenticated);
            }
            Err(ControllerRoundError::Direct(error)) => return Err(error),
            Ok(exit) => match exit {
                Some(ControllerEnd::Finish(reason)) => reason,
                Some(ControllerEnd::BudgetExhausted) => "budget_exhausted",
                Some(ControllerEnd::Detached) => {
                    rounds.turn.close_open();
                    rounds.turn.persist_rows(authenticated)?;
                    return Ok(std::mem::take(&mut rounds.turn.rows));
                }
                None => "budget_exhausted",
            },
        };
        rounds.turn.close_open();
        rounds.turn.persist_rows(authenticated)?;
        (rounds.turn.emit)(json!({"type": "agent_end", "reason": reason}));
        Ok(std::mem::take(&mut rounds.turn.rows))
    }

    fn now(&self) -> String {
        self.deps.clock.now()
    }

    fn assistant_meta(&self) -> Value {
        assistant_metadata(&self.config.model, &self.config.provider)
    }

    fn step(
        &mut self,
        chunks: Box<dyn Iterator<Item = Result<Value, FactoryError>>>,
        chat: &mut Vec<Value>,
    ) -> Result<Next, StepFailure> {
        let mut message: Option<String> = None;
        let mut text = String::new();
        let mut calls: BTreeMap<u64, CallAcc> = BTreeMap::new();
        let mut first = true;
        for chunk in chunks {
            let chunk = match chunk.and_then(reject_refused_completion) {
                Ok(chunk) => chunk,
                Err(_) if self.cancelled() => {
                    return self
                        .finish_aborted(message, &text)
                        .map_err(StepFailure::provider);
                }
                Err(error) => {
                    if let Some(id) = message.filter(|_| !text.is_empty() && self.open.is_none()) {
                        (self.emit)(json!({"type":"message_end", "id":id}));
                        self.close_live(&id);
                    }
                    return Ok(Next::ProviderFailure(error));
                }
            };
            if let Some(usage) = usage_report(&chunk) {
                (self.emit)(json!({"type": "usage", "usage": usage}));
                continue;
            }
            if std::mem::take(&mut first) {
                self.begin_step();
            }
            let delta = parse_chunk(&chunk).map_err(StepFailure::provider)?;
            self.apply_text(&delta, &mut message, &mut text)
                .map_err(StepFailure::provider)?;
            self.apply_tool_calls(&delta, &mut message, &mut calls)
                .map_err(StepFailure::provider)?;
            if self.cancelled() {
                break;
            }
        }
        if self.cancelled() {
            return self
                .finish_aborted(message, &text)
                .map_err(StepFailure::cancelled);
        }
        if !calls.is_empty() {
            let mid = self.message_for(&mut message);
            return self.finish_tools(&mid, &text, calls, chat);
        }
        if let Some(mid) = message {
            let now = self.now();
            (self.emit)(json!({"type": "message_end", "id": mid}));
            self.close_live(&mid);
            let mut parts = self.take_open_parts();
            parts.push(text_part(&text, &now));
            let row = stored_assistant(
                &mid,
                &self.config.thread_id,
                &self.config.resource_id,
                &now,
                parts,
                Some(&text),
                Some(self.assistant_meta()),
            );
            self.rows.push(row);
        }
        Ok(Next::Finish("complete"))
    }

    fn apply_text(
        &mut self,
        delta: &ChunkDelta,
        message: &mut Option<String>,
        text: &mut String,
    ) -> Result<(), FactoryError> {
        let Some(piece) = delta.text.as_deref().filter(|piece| !piece.is_empty()) else {
            return Ok(());
        };
        if text.is_empty() && self.open.is_none() {
            let id = message.take().unwrap_or_else(|| self.deps.ids.next_id());
            self.start_message(&id);
            *message = Some(id);
        } else if message.is_none() {
            *message = self.open.as_ref().map(|open| open.mid.clone());
        }
        if let Some(open) = self.open.as_ref().filter(|_| text.is_empty()) {
            let event = json!({
                "type": "message_update",
                "id": open.mid,
                "event": {"type": "part", "index": open.live, "part": {"type": "text", "text": ""}},
            });
            (self.emit)(event);
        }
        text.push_str(piece);
        let id = message.as_deref().unwrap_or_default();
        (self.emit)(json!({
            "type": "message_update",
            "id": id,
            "event": {"type": "text-delta", "delta": piece},
        }));
        Ok(())
    }

    fn apply_tool_calls(
        &mut self,
        delta: &ChunkDelta,
        message: &mut Option<String>,
        calls: &mut BTreeMap<u64, CallAcc>,
    ) -> Result<(), FactoryError> {
        for call in &delta.tool_calls {
            let mid = self.message_for(message);
            let acc = match calls.entry(call.index) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let (Some(id), Some(name)) = (call.id.clone(), call.name.clone()) else {
                        return Err(FactoryError::new("tool call delta has no id or name"));
                    };
                    (self.emit)(json!({
                        "type": "tool_input_start",
                        "threadId": self.config.thread_id,
                        "toolCallId": id,
                        "toolName": name,
                        "messageId": mid,
                    }));
                    entry.insert(CallAcc {
                        id,
                        name,
                        args: String::new(),
                    })
                }
            };
            if let Some(fragment) = call.arguments.as_deref().filter(|f| !f.is_empty()) {
                acc.args.push_str(fragment);
                (self.emit)(json!({
                    "type": "tool_input_delta",
                    "threadId": self.config.thread_id,
                    "toolCallId": acc.id,
                    "argsTextDelta": fragment,
                    "toolName": acc.name,
                    "messageId": mid,
                }));
            }
        }
        Ok(())
    }

    fn cancelled(&self) -> bool {
        self.deps.cancel.load(Ordering::Relaxed)
    }

    fn close_live(&mut self, id: &str) {
        if self.live.as_deref() == Some(id) {
            self.live = None;
        }
    }

    fn finish_aborted(
        &mut self,
        message: Option<String>,
        text: &str,
    ) -> Result<Next, FactoryError> {
        if text.is_empty() {
            return Ok(Next::Finish("aborted"));
        }
        if let Some(mid) = message {
            let now = self.now();
            (self.emit)(json!({"type": "message_end", "id": mid}));
            self.close_live(&mid);
            let partial = self.deps.ids.next_id();
            let mut parts = self.take_open_parts();
            parts.push(text_part(text, &now));
            self.rows.push(stored_assistant(
                &partial,
                &self.config.thread_id,
                &self.config.resource_id,
                &now,
                parts,
                Some(text),
                None,
            ));
        }
        Ok(Next::Finish("aborted"))
    }

    fn finish_tools(
        &mut self,
        mid: &str,
        text: &str,
        calls: BTreeMap<u64, CallAcc>,
        chat: &mut Vec<Value>,
    ) -> Result<Next, StepFailure> {
        let now = self.now();
        let thread = self.config.thread_id.clone();
        let ready = self
            .ready_calls(&thread, mid, calls)
            .map_err(StepFailure::arguments)?;
        let (mut stored_parts, live) = match self.open.take() {
            Some(open) => (open.parts, open.live),
            None => (Vec::with_capacity(ready.len() + 2), 0),
        };
        let base = live + usize::from(!text.is_empty());
        if base == 0 {
            self.start_call_message(mid, &thread, &now, &ready);
        } else {
            self.announce_calls(mid, base, &ready);
        }
        if !text.is_empty() {
            stored_parts.push(text_part(text, &now));
        }
        let mut wire_calls = Vec::with_capacity(ready.len());
        let mut tool_rows = Vec::with_capacity(ready.len());
        for (index, call) in ready.iter().enumerate() {
            let done = match self.run_call(&thread, mid, base + index, call, &now) {
                Ok(Some(done)) => done,
                Ok(None) => {
                    if !stored_parts.is_empty() {
                        let content = (!text.is_empty()).then_some(text);
                        self.store_step(mid, &now, stored_parts, content, base + wire_calls.len());
                    }
                    return Ok(Next::Detached);
                }
                Err(failure) => {
                    if !stored_parts.is_empty() && !self.cancelled() {
                        let content = (!text.is_empty()).then_some(text);
                        self.store_step(mid, &now, stored_parts, content, base + wire_calls.len());
                    }
                    return Err(failure);
                }
            };
            stored_parts.push(done.stored);
            wire_calls.push(json!({
                "id": call.id,
                "type": "function",
                "function": {"name": call.name, "arguments": call.raw_args},
            }));
            tool_rows.push(json!({
                "role": "tool",
                "tool_call_id": call.id,
                "content": done.wire,
            }));
        }
        let content = (!text.is_empty()).then_some(text);
        chat.push(json!({"role": "assistant", "content": content, "tool_calls": wire_calls}));
        chat.extend(tool_rows);
        self.store_step(mid, &now, stored_parts, content, base + ready.len());
        Ok(Next::Tools)
    }

    fn persist_turn_failure(
        &mut self,
        failure: StepFailure,
        authenticated: bool,
    ) -> Result<Vec<Value>, FactoryError> {
        if !self.cancelled() {
            self.close_open();
            if let Some(live) = self.live.take() {
                (self.emit)(json!({"type": "message_end", "id": live}));
            }
            let id = self.deps.ids.next_id();
            let now = self.now();
            self.rows.push(stored_assistant(
                &id,
                &self.config.thread_id,
                &self.config.resource_id,
                &now,
                vec![error_part(json!({"name": failure.name}), &now)],
                None,
                Some(self.assistant_meta()),
            ));
            self.persist_rows(authenticated)?;
        }
        Err(failure.error)
    }

    fn persist_rows(&mut self, authenticated: bool) -> Result<(), FactoryError> {
        if authenticated {
            for row in &mut self.rows {
                finalize_stored_row(row)?;
            }
        }
        self.deps.sink.save(&self.rows)
    }

    fn store_step(
        &mut self,
        mid: &str,
        now: &str,
        mut parts: Vec<Value>,
        content: Option<&str>,
        live: usize,
    ) {
        if self.config.yolo {
            self.open = Some(Open {
                mid: mid.to_owned(),
                parts,
                live,
            });
            return;
        }
        (self.emit)(json!({"type": "message_end", "id": mid}));
        self.close_live(mid);
        parts.push(step_start_part(now));
        let metadata = json!({
            "modelId": self.config.model,
            "provider": self.config.provider,
            "scarlett": {"responseBoundary": true},
        });
        self.rows.push(stored_assistant(
            mid,
            &self.config.thread_id,
            &self.config.resource_id,
            now,
            parts,
            content,
            Some(metadata),
        ));
    }

    fn start_message(&mut self, id: &str) {
        let now = self.now();
        let start = assistant_start(
            id,
            &self.config.thread_id,
            &now,
            vec![empty_text_part()],
            self.assistant_meta(),
        );
        (self.emit)(json!({"type": "message_start", "message": start}));
        self.live = Some(id.to_owned());
    }

    fn message_for(&mut self, slot: &mut Option<String>) -> String {
        if let Some(mid) = slot {
            return mid.clone();
        }
        let mid = match self.open.as_ref().map(|open| open.mid.clone()) {
            Some(mid) => mid,
            None => self.deps.ids.next_id(),
        };
        *slot = Some(mid.clone());
        mid
    }

    fn begin_step(&mut self) {
        if self.open.is_none() {
            return;
        }
        let part = json!({
            "type": "step-start",
            "createdAt": self.now(),
            "model": format!("{}/{}", self.config.provider, self.config.model),
        });
        if let Some(open) = self.open.as_mut() {
            open.parts.push(part);
        }
    }

    fn close_open(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let now = self.now();
        (self.emit)(json!({"type": "message_end", "id": open.mid}));
        self.close_live(&open.mid);
        self.rows.push(stored_assistant(
            &open.mid,
            &self.config.thread_id,
            &self.config.resource_id,
            &now,
            open.parts,
            None,
            Some(self.assistant_meta()),
        ));
    }

    fn take_open_parts(&mut self) -> Vec<Value> {
        self.open.take().map(|open| open.parts).unwrap_or_default()
    }

    fn start_call_message(&mut self, mid: &str, thread: &str, now: &str, ready: &[ReadyCall]) {
        let parts: Vec<Value> = ready
            .iter()
            .map(|call| call_part(&call.id, &call.name, &call.args))
            .collect();
        let start = assistant_start(mid, thread, now, parts, self.assistant_meta());
        (self.emit)(json!({"type": "message_start", "message": start}));
        self.live = Some(mid.to_owned());
    }

    fn announce_calls(&mut self, mid: &str, base: usize, ready: &[ReadyCall]) {
        for (index, call) in ready.iter().enumerate() {
            (self.emit)(json!({
                "type": "message_update",
                "id": mid,
                "event": {
                    "type": "part",
                    "index": base + index,
                    "part": call_part(&call.id, &call.name, &call.args),
                },
            }));
        }
    }

    fn ready_calls(
        &mut self,
        thread: &str,
        mid: &str,
        calls: BTreeMap<u64, CallAcc>,
    ) -> Result<Vec<ReadyCall>, FactoryError> {
        let mut ready = Vec::with_capacity(calls.len());
        for acc in calls.into_values() {
            (self.emit)(json!({
                "type": "tool_input_end",
                "threadId": thread,
                "toolCallId": acc.id,
                "messageId": mid,
            }));
            let args: Value = serde_json::from_str(&acc.args)
                .map_err(|e| FactoryError::new(format!("tool call arguments are not JSON: {e}")))?;
            ready.push(ReadyCall {
                id: acc.id,
                name: acc.name,
                raw_args: acc.args,
                args,
            });
        }
        Ok(ready)
    }

    fn run_call(
        &mut self,
        thread: &str,
        mid: &str,
        index: usize,
        call: &ReadyCall,
        now: &str,
    ) -> Result<Option<CallDone>, StepFailure> {
        if self.cancelled() {
            return Err(StepFailure::cancelled(FactoryError::new(
                "controller turn cancelled",
            )));
        }
        (self.emit)(json!({
            "type": "tool_start",
            "threadId": thread,
            "toolCallId": call.id,
            "toolName": call.name,
            "args": call.args,
        }));
        if self
            .permitted_tools
            .as_ref()
            .is_some_and(|permitted| !permitted.contains(&call.name))
        {
            let reason = "tool is not permitted for this role";
            return Ok(Some(self.deny_call(thread, mid, index, call, reason, now)));
        }
        if self.config.yolo {
            return self
                .run_approved(thread, mid, index, call, now, false)
                .map(Some);
        }
        self.deps
            .approval
            .arm(&call.id, &call.name, &call.args)
            .map_err(StepFailure::approval)?;
        (self.emit)(json!({
            "type": "tool_approval_required",
            "threadId": thread,
            "toolCallId": call.id,
            "toolName": call.name,
            "args": call.args,
        }));
        match self
            .deps
            .approval
            .decide(&call.id, &call.name, &call.args)
            .map_err(StepFailure::approval)?
        {
            // Cancelling a parked turn can release the gate with a synthetic denial.
            _ if self.cancelled() => Err(StepFailure::cancelled(FactoryError::new(
                "controller turn cancelled",
            ))),
            ApprovalDecision::Approved => self
                .run_approved(thread, mid, index, call, now, true)
                .map(Some),
            ApprovalDecision::Denied { reason } => {
                Ok(Some(self.deny_call(thread, mid, index, call, &reason, now)))
            }
            ApprovalDecision::Detached => Ok(None),
        }
    }

    fn run_approved(
        &mut self,
        thread: &str,
        mid: &str,
        index: usize,
        call: &ReadyCall,
        now: &str,
        asked: bool,
    ) -> Result<CallDone, StepFailure> {
        let result = self
            .deps
            .tools
            .run(&call.name, &call.args)
            .map_err(StepFailure::tool)?;
        (self.emit)(json!({
            "type": "message_update",
            "id": mid,
            "event": {
                "type": "part",
                "index": index,
                "part": result_part(&call.id, &call.name, &call.args, &result),
            },
        }));
        (self.emit)(json!({
            "type": "tool_end",
            "threadId": thread,
            "toolCallId": call.id,
            "result": result,
            "isError": false,
        }));
        Ok(CallDone {
            stored: stored_tool_part(&call.id, &call.name, &call.args, &result, now, asked),
            wire: result.to_string(),
        })
    }

    fn deny_call(
        &mut self,
        thread: &str,
        mid: &str,
        index: usize,
        call: &ReadyCall,
        reason: &str,
        now: &str,
    ) -> CallDone {
        (self.emit)(json!({
            "type": "message_update",
            "id": mid,
            "event": {
                "type": "part",
                "index": index,
                "part": denied_call_part(&call.id, &call.name, &call.args, reason),
            },
        }));
        (self.emit)(json!({
            "type": "tool_end",
            "threadId": thread,
            "toolCallId": call.id,
            "result": reason,
            "isError": false,
            "denied": true,
        }));
        CallDone {
            stored: denied_tool_part(&call.id, &call.name, &call.args, reason, now),
            wire: reason.to_owned(),
        }
    }

    fn provider_error(
        &mut self,
        status: u16,
        url: &str,
        request: &Value,
        headers: &BTreeMap<String, String>,
        raw: &str,
    ) {
        let id = self.deps.ids.next_id();
        let now = self.now();
        let data: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        let envelope = data.get("error");
        let message = envelope
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .unwrap_or(raw)
            .to_owned();
        let mut codes: Vec<String> = Vec::new();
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
        let name = "AI_APICallError";
        (self.emit)(json!({"type": "error", "error": {
            "message": message,
            "name": name,
            "stack": null,
            "url": url,
            "requestBodyValues": request,
            "statusCode": status,
            "responseHeaders": response_headers,
            "responseBody": raw,
            "isRetryable": retryable,
            "data": data,
        }}));
        let stored = json!({
            "name": name,
            "message": message,
            "statusCode": status,
            "responseBody": raw,
            "modelId": self.config.model,
            "codes": codes,
        });
        self.rows.push(stored_assistant(
            &id,
            &self.config.thread_id,
            &self.config.resource_id,
            &now,
            vec![error_part(stored, &now)],
            None,
            None,
        ));
    }
}

#[cfg(test)]
mod budget_tests;
