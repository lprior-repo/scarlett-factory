//! One controller turn: the user's signal, the streamed assistant steps, tool
//! rounds, a provider error or an abort, and the rows saved at the end.
//! Ids, time, tools, approval, cancel and persistence sit behind the traits below.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use crate::FactoryError;
use crate::controller_chat::{
    CancelFlag, ChatProvider, ChatReply, ChunkDelta, build_chat_request, parse_chunk,
};
use crate::controller_rows::finalize_stored_row;
use crate::controller_rows::{
    UserSignal, assistant_metadata, assistant_start, call_part, denied_call_part, denied_tool_part,
    empty_text_part, error_part, result_part, step_start_part, stored_assistant, stored_tool_part,
    text_part,
};
use crate::retry::is_retryable;
use crate::thread_history::{ThreadHistory, chat_history};

pub use crate::controller_rows::{AuthenticatedTurn, AuthorId};

/// Draws the next message id.
pub trait IdSource {
    fn next_id(&mut self) -> String;
}

/// The turn's clock, as the timestamp string stored on rows and events.
pub trait Clock {
    fn now(&self) -> String;
}

/// Runs one tool call. An `Err` ends the turn with that error.
pub trait ToolRunner {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError>;
}

/// The user's answer to one tool call's approval request.
#[derive(Clone, Debug, PartialEq)]
pub enum ApprovalDecision {
    Approved,
    Denied {
        reason: String,
    },
    /// Released by a host detaching from the thread: the call is neither run
    /// nor declined, and the run stops without a further event.
    Detached,
}

/// Decides whether a requested tool call may run.
pub trait ApprovalGate {
    fn decide(
        &mut self,
        call_id: &str,
        name: &str,
        args: &Value,
    ) -> Result<ApprovalDecision, FactoryError>;
}

/// A finished call: the part it stores and the content its tool message sends.
struct CallDone {
    stored: Value,
    wire: String,
}

/// Receives the rows a finished turn stores, in order, in one call.
pub trait RowSink {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError>;
}

/// The thread-scoped settings one turn runs under.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnConfig {
    pub model: String,
    pub provider: String,
    pub instructions: String,
    pub thread_id: String,
    pub resource_id: String,
    pub tools: Vec<Value>,
    /// Provider requests one turn may make (the JS controller's `maxSteps`).
    pub max_steps: usize,
    /// Runs every tool without asking, as the JS `yolo` session state does.
    pub yolo: bool,
}

/// The dependencies a turn draws on.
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

/// What a turn emitted and stored.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnRecord {
    pub events: Vec<Value>,
    pub rows: Vec<Value>,
}

/// Runs one turn for the user's `text`.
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
    Turn {
        config,
        deps,
        emit,
        rows: Vec::new(),
        open: None,
    }
    .run(text, authenticated)
}

/// A tool call being streamed, keyed by its index in the step.
struct CallAcc {
    id: String,
    name: String,
    args: String,
}

/// A call whose arguments have been read in full.
struct ReadyCall {
    id: String,
    name: String,
    raw_args: String,
    args: Value,
}

/// Whether the loop continues after one streamed step.
enum Next {
    Tools,
    Finish(&'static str),
    Detached,
}

struct Turn<'a, 'sink> {
    config: &'a TurnConfig,
    deps: TurnDeps<'a>,
    emit: &'sink mut dyn FnMut(Value),
    rows: Vec<Value>,
    /// The assistant message a yolo turn leaves open across tool steps.
    open: Option<Open>,
}

/// An assistant message left open across the steps of one response.
struct Open {
    mid: String,
    parts: Vec<Value>,
    /// Text and tool parts so far; step starts are not counted.
    live: usize,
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
        self.start_user(text, authenticated);
        let mut chat = vec![json!({"role": "system", "content": self.config.instructions})];
        chat.extend(chat_history(&self.deps.history.stored_rows()?)?);
        chat.push(json!({"role": "user", "content": text}));
        let mut steps = 0;
        let reason = loop {
            let request = build_chat_request(&self.config.model, &chat, &self.config.tools);
            match self.deps.provider.stream(&request, &self.deps.cancel)? {
                ChatReply::Status {
                    status,
                    url,
                    headers,
                    body,
                } => {
                    self.provider_error(status, &url, &request, &headers, &body);
                    break "error";
                }
                ChatReply::Stream(chunks) => match self.step(chunks, &mut chat)? {
                    Next::Tools if self.config.yolo => {
                        steps += 1;
                        if steps == self.config.max_steps {
                            break "complete";
                        }
                    }
                    Next::Tools => {}
                    Next::Finish(reason) => break reason,
                    Next::Detached => return self.persist_rows(authenticated.is_some()),
                },
            }
        };
        self.close_open();
        (self.emit)(json!({"type": "agent_end", "reason": reason}));
        self.persist_rows(authenticated.is_some())
    }

    fn now(&self) -> String {
        self.deps.clock.now()
    }

    fn assistant_meta(&self) -> Value {
        assistant_metadata(&self.config.model, &self.config.provider)
    }

    /// Streams one step. Text ends the turn; tool calls run and the loop
    /// continues; an abort ends the turn with whatever text arrived.
    fn step(
        &mut self,
        chunks: Box<dyn Iterator<Item = Result<Value, FactoryError>>>,
        chat: &mut Vec<Value>,
    ) -> Result<Next, FactoryError> {
        let mut message: Option<String> = None;
        let mut text = String::new();
        let mut calls: BTreeMap<u64, CallAcc> = BTreeMap::new();
        let mut first = true;
        for chunk in chunks {
            let chunk = chunk?;
            if std::mem::take(&mut first) {
                self.begin_step();
            }
            let delta = parse_chunk(&chunk)?;
            self.apply_text(&delta, &mut message, &mut text)?;
            self.apply_tool_calls(&delta, &mut message, &mut calls)?;
            if self.cancelled() {
                break;
            }
        }
        if self.cancelled() {
            return self.finish_aborted(message, &text);
        }
        if !calls.is_empty() {
            let mid = self.message_for(&mut message);
            return self.finish_tools(&mid, &text, calls, chat);
        }
        if let Some(mid) = message {
            let now = self.now();
            (self.emit)(json!({"type": "message_end", "id": mid}));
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

    fn finish_aborted(
        &mut self,
        message: Option<String>,
        text: &str,
    ) -> Result<Next, FactoryError> {
        // Only streamed text is kept: a call still streaming its arguments
        // leaves no part behind, and no message end is emitted for it.
        if text.is_empty() {
            return Ok(Next::Finish("aborted"));
        }
        if let Some(mid) = message {
            let now = self.now();
            (self.emit)(json!({"type": "message_end", "id": mid}));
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

    /// Runs each call in order and stores the step. Text streamed before the
    /// calls shares the message: its start already went out, so each call is
    /// announced by a part update instead of a message start.
    fn finish_tools(
        &mut self,
        mid: &str,
        text: &str,
        calls: BTreeMap<u64, CallAcc>,
        chat: &mut Vec<Value>,
    ) -> Result<Next, FactoryError> {
        let now = self.now();
        let thread = self.config.thread_id.clone();
        let ready = self.ready_calls(&thread, mid, calls)?;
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
            let Some(done) = self.run_call(&thread, mid, base + index, call, &now)? else {
                return Ok(Next::Detached);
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

    fn persist_rows(mut self, authenticated: bool) -> Result<Vec<Value>, FactoryError> {
        if authenticated {
            for row in &mut self.rows {
                finalize_stored_row(row)?;
            }
        }
        self.deps.sink.save(&self.rows)?;
        Ok(self.rows)
    }

    /// Keeps a yolo turn's message open for its next step; otherwise ends the
    /// message now, with a response boundary.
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
        parts.push(step_start_part(now));
        let metadata = json!({
            "modelId": self.config.model,
            "provider": self.config.provider,
            "mastra": {"responseBoundary": true},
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

    /// Announces a message's start; its only part is an empty text part.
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
    }

    /// The step's message id: the one already in `slot`, else the open
    /// message's when a step continues it, else a fresh one.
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

    /// Begins a streamed step. In a yolo turn, a step after tool calls
    /// continues the open message with a step start; provider response ids
    /// do not split the message.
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

    /// Ends the open message, if any, with the parts it has so far.
    fn close_open(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let now = self.now();
        (self.emit)(json!({"type": "message_end", "id": open.mid}));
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

    /// Takes the open message's parts for the message that ends it.
    fn take_open_parts(&mut self) -> Vec<Value> {
        self.open.take().map(|open| open.parts).unwrap_or_default()
    }

    /// Starts a message whose parts are the step's calls.
    fn start_call_message(&mut self, mid: &str, thread: &str, now: &str, ready: &[ReadyCall]) {
        let parts: Vec<Value> = ready
            .iter()
            .map(|call| call_part(&call.id, &call.name, &call.args))
            .collect();
        let start = assistant_start(mid, thread, now, parts, self.assistant_meta());
        (self.emit)(json!({"type": "message_start", "message": start}));
    }

    /// Announces each call as a part of the message already started by text.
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

    /// Closes each streamed call and parses its arguments as JSON.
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

    /// Runs one call: its start and approval events, then the tool when the
    /// user approves it, or the declined output when they do not.
    fn run_call(
        &mut self,
        thread: &str,
        mid: &str,
        index: usize,
        call: &ReadyCall,
        now: &str,
    ) -> Result<Option<CallDone>, FactoryError> {
        (self.emit)(json!({
            "type": "tool_start",
            "threadId": thread,
            "toolCallId": call.id,
            "toolName": call.name,
            "args": call.args,
        }));
        if self.config.yolo {
            return self
                .run_approved(thread, mid, index, call, now, false)
                .map(Some);
        }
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
            .decide(&call.id, &call.name, &call.args)?
        {
            ApprovalDecision::Approved => self
                .run_approved(thread, mid, index, call, now, true)
                .map(Some),
            ApprovalDecision::Denied { reason } => {
                Ok(Some(self.deny_call(thread, mid, index, call, &reason, now)))
            }
            ApprovalDecision::Detached => Ok(None),
        }
    }

    /// Runs an approved call, then emits its result part and end event.
    fn run_approved(
        &mut self,
        thread: &str,
        mid: &str,
        index: usize,
        call: &ReadyCall,
        now: &str,
        asked: bool,
    ) -> Result<CallDone, FactoryError> {
        let result = self.deps.tools.run(&call.name, &call.args)?;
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

    /// Ends a declined call without running its tool: the output part carries
    /// the reason, and the tool message sends that reason back to the model.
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

    /// Emits the error event and stores the error row for a non-2xx answer.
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
