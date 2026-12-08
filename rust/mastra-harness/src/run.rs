//! One agent turn: user signal, provider call with retries, stream reduction, and run end.
//!
//! The turn loop is `factory-turn`'s `drive_turn_with`; this module supplies the model's wire,
//! the provider adapter that streams each reply into the recorder, and the run's events.

use std::collections::BTreeMap;

use factory_turn::FactoryError;
use factory_turn::anthropic_stream::AnthropicStreamReducer;
use factory_turn::provider::{ProviderReply, WireRequest};
use factory_turn::reply_source::ReplySource;
use factory_turn::responses_stream::StreamReducer;
use factory_turn::responses_wire::parse_responses_step;
use factory_turn::signal_queue::{QueuedSignal, QueuedSignals, SignalDelivery, SignalQueue};
use factory_turn::step_observer::StepObserver;
use factory_turn::turn_loop::{
    Authorization, ParkedCall, ToolAuthorizer, TurnCall, TurnFailure, Unrestricted,
    drive_turn_signaled,
};
use factory_turn::turn_messages::{Message, Part, Role, ToolOutput};
use factory_turn::turn_registry::Registry;
use factory_turn::turn_tools::ToolSet;
use factory_turn::turn_wire::{ModelStep, TurnWire, parse_step as parse_anthropic_step};
use serde_json::{Value, json};

use crate::env::Env;
use crate::messages::{UserTurn, provider_error_row, signal_event, signal_row, user_row, user_signal_event};
use crate::provider::{Provider, ProviderResponse, is_retryable, retry_delay_ms};
use crate::request::{Model, Wire, turn_body};
use crate::resume::{DECLINED_OUTPUT, PersistedFollowUp, approved_output, persisted_follow_up};
use crate::stream::Recorder;
use crate::suspend_tools::suspend_tools;
use crate::sync_cell::SyncCell;

/// Events emitted and rows stored by one turn.
#[derive(Debug, PartialEq)]
pub struct Turn {
    pub events: Vec<Value>,
    pub messages: Vec<Value>,
    /// The call the turn parked at, awaiting an approve or decline; `None` when it ended.
    pub parked: Option<ParkedCall>,
}

/// Receives each event of a turn as it is produced, before the turn ends.
pub trait EventSink: Sync {
    fn emit(&self, event: &Value);
}

/// Discards events: for turns whose events are returned in the `Turn` alone.
pub struct NoSink;

impl EventSink for NoSink {
    fn emit(&self, _event: &Value) {}
}

/// Emits `event` to `sink`, then keeps it in the turn's events.
fn record(sink: &dyn EventSink, events: &mut Vec<Value>, event: Value) {
    sink.emit(&event);
    events.push(event);
}

/// Live-run bookkeeping the host owns (`LiveRunRegistry` in `factory-live-sessions`).
/// The turn registers at `agent_start` and reports its end through the guard.
pub trait RunLifecycle: Sync {
    type Guard: RunGuard + Send;
    fn begin_run(&self, thread: &str, run_id: &str) -> Self::Guard;
}

pub trait RunGuard: Send {
    /// `agent_end`; `suspended` keeps the run registered until resume or abort.
    fn agent_end(&mut self, suspended: bool);
}

/// Holds a registered run until its end is reported. Dropping it while still open ends the run
/// as a non-suspended failure, so every early exit after `begin_run` leaves no live run behind.
struct OpenRun<G: RunGuard> {
    guard: G,
    open: bool,
}

impl<G: RunGuard> RunGuard for OpenRun<G> {
    fn agent_end(&mut self, suspended: bool) {
        self.open = false;
        self.guard.agent_end(suspended);
    }
}

impl<G: RunGuard> Drop for OpenRun<G> {
    fn drop(&mut self) {
        if self.open {
            self.guard.agent_end(false);
        }
    }
}

pub struct Runtime<P: Provider, E: Env, L: RunLifecycle> {
    pub provider: P,
    pub env: E,
    pub lifecycle: L,
    /// The model every turn calls.
    pub model: Model,
}

/// The request and response of a failed provider call, kept for the stored error.
struct HttpFailure {
    url: String,
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
    request: Value,
}

/// Parks at the first tool call: the turn ends there and waits for an answer.
struct ParkAll;

impl ToolAuthorizer for ParkAll {
    fn authorize(&self, _name: &str, _input: &Value) -> Authorization {
        Authorization::Park
    }
}

/// The model's wire for one harness turn. The request carries the prompt and the transcript the
/// turn has so far.
struct HarnessWire<'p> {
    system: &'p str,
    prompt: &'p UserTurn,
    model: Model,
}

impl TurnWire for HarnessWire<'_> {
    type Transcript = Vec<Message>;

    fn request(
        &self,
        transcript: &Vec<Message>,
        _tools: &ToolSet,
    ) -> Result<WireRequest, FactoryError> {
        let body = turn_body(&self.model, self.system, self.prompt, transcript)?;
        Ok(WireRequest {
            path: self.model.wire.path().to_owned(),
            headers: BTreeMap::new(),
            body,
        })
    }

    fn read(&self, reply: &Value) -> Result<ModelStep, FactoryError> {
        match self.model.wire {
            Wire::Responses => parse_responses_step(reply),
            Wire::Anthropic => parse_anthropic_step(reply),
        }
    }

    fn record_step(
        &self,
        transcript: &mut Vec<Message>,
        _request: &WireRequest,
        _reply: &Value,
        step: ModelStep,
    ) {
        transcript.push(Message {
            role: Role::Assistant,
            parts: step.parts,
        });
    }

    fn record_results(&self, transcript: &mut Vec<Message>, results: Vec<Part>) {
        transcript.push(Message {
            role: Role::Tool,
            parts: results,
        });
    }

    fn messages(transcript: &Vec<Message>) -> &[Message] {
        transcript.as_slice()
    }
}

/// Accumulates one SSE body into its reply, in the wire's stream format.
enum Reducer {
    Responses(StreamReducer),
    Anthropic(AnthropicStreamReducer),
}

impl Reducer {
    fn new(wire: Wire) -> Self {
        match wire {
            Wire::Responses => Self::Responses(StreamReducer::new()),
            Wire::Anthropic => Self::Anthropic(AnthropicStreamReducer::new()),
        }
    }

    fn push(&mut self, chunk: &[u8], observer: &impl StepObserver) -> Result<(), FactoryError> {
        match self {
            Self::Responses(reducer) => reducer.push(chunk, observer),
            Self::Anthropic(reducer) => reducer.push(chunk, observer),
        }
    }

    fn finish(self, observer: &impl StepObserver) -> Value {
        match self {
            Self::Responses(reducer) => reducer.finish(observer),
            Self::Anthropic(reducer) => reducer.finish(observer),
        }
    }
}

/// Serves each model request from the blocking provider and streams its body into the
/// recorder. A non-2xx reply is stored in `failure` and returned with its parsed body.
struct Adapter<'a, P: Provider, E: Env> {
    provider: &'a P,
    env: &'a E,
    recorder: &'a Recorder<'a, E>,
    model: Model,
    failure: SyncCell<Option<HttpFailure>>,
}

impl<P: Provider, E: Env> Adapter<'_, P, E> {
    async fn exchange(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        self.recorder.set_request(&request.body);
        let mut attempt = 1;
        loop {
            match self.provider.post(self.model.wire, &request.body).await {
                ProviderResponse::Ok { body } => {
                    let mut reducer = Reducer::new(self.model.wire);
                    reducer.push(body.as_bytes(), self.recorder)?;
                    let completed = reducer.finish(self.recorder);
                    if let Some(error) = self.recorder.take_error() {
                        return Err(error);
                    }
                    if self.recorder.stream_failed() {
                        return Err(FactoryError::new("provider stream failed"));
                    }
                    if let Some(failed) = self.recorder.take_payload_error() {
                        let Some(ms) = retry_delay_ms(attempt) else {
                            self.recorder.fail_exhausted(&failed);
                            return Err(FactoryError::new(failed.to_string()));
                        };
                        self.env.sleep_ms(ms).await;
                        attempt += 1;
                        continue;
                    }
                    return Ok(ProviderReply {
                        status: 200,
                        body: completed,
                    });
                }
                ProviderResponse::Transport { message } => {
                    return Err(FactoryError::new(message));
                }
                ProviderResponse::Http {
                    url,
                    status,
                    headers,
                    body,
                } => {
                    if is_retryable(status)
                        && let Some(ms) = retry_delay_ms(attempt)
                    {
                        self.env.sleep_ms(ms).await;
                        attempt += 1;
                        continue;
                    }
                    let parsed = match serde_json::from_str(&body) {
                        Ok(value) => value,
                        Err(_) => Value::String(body.clone()),
                    };
                    *self.failure.borrow_mut() = Some(HttpFailure {
                        url,
                        status,
                        headers,
                        body,
                        request: request.body.clone(),
                    });
                    return Ok(ProviderReply {
                        status,
                        body: parsed,
                    });
                }
            }
        }
    }
}

impl<P: Provider, E: Env> ReplySource for Adapter<'_, P, E> {
    fn reply(
        &self,
        request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send {
        self.exchange(request)
    }
}

impl<P: Provider, E: Env, L: RunLifecycle> Runtime<P, E, L> {
    /// Runs one user turn on a thread with no prior history. The turn's events are returned in it.
    pub async fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
    ) -> Result<Turn, FactoryError> {
        self.run_turn_with_sink(&NoSink, thread, resource, system, prompt)
            .await
    }

    /// Runs one user turn on a thread with no prior history, offering each event to `sink` as
    /// it is produced.
    pub async fn run_turn_with_sink(
        &self,
        sink: &dyn EventSink,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
    ) -> Result<Turn, FactoryError> {
        let run_id = self.env.new_id();
        self.run_turn_as(sink, None, &run_id, thread, resource, system, prompt, || {})
            .await
    }

    /// Runs one user turn on a thread with no prior history, draining `queue` into the
    /// transcript before each model call.
    pub async fn run_turn_queued(
        &self,
        sink: &dyn EventSink,
        queue: &SignalQueue,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
    ) -> Result<Turn, FactoryError> {
        let run_id = self.env.new_id();
        self.run_turn_as(
            sink,
            Some(queue),
            &run_id,
            thread,
            resource,
            system,
            prompt,
            || {},
        )
        .await
    }

    /// Runs the turn under `run_id`, which the caller minted. `registered` runs once the
    /// lifecycle has the run.
    pub(crate) async fn run_turn_as(
        &self,
        sink: &dyn EventSink,
        queue: Option<&SignalQueue>,
        run_id: &str,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
        registered: impl FnOnce(),
    ) -> Result<Turn, FactoryError> {
        let mut guard = OpenRun {
            guard: self.lifecycle.begin_run(thread, run_id),
            open: true,
        };
        registered();
        let mut events = Vec::new();
        let mut messages = Vec::new();
        record(sink, &mut events, json!({"type": "agent_start"}));

        let user_id = self.env.new_id();
        let ts = self.env.now_iso();
        record(
            sink,
            &mut events,
            json!({"type": "message_start",
            "message": user_signal_event(&user_id, prompt, &ts)}),
        );
        record(
            sink,
            &mut events,
            json!({"type": "message_end", "id": user_id}),
        );
        messages.push(user_row(&user_id, thread, resource, prompt, &ts));

        self.drive(
            sink,
            &mut guard,
            (run_id, thread, resource),
            system,
            prompt,
            Vec::new(),
            Turn {
                events,
                messages,
                parked: None,
            },
            queue,
        )
        .await
    }

    /// Answers a parked call with a decline and runs the continuation: the model is called with
    /// the parked step and its refusal, and its reply is the turn's answer.
    pub async fn decline_parked(
        &self,
        sink: &dyn EventSink,
        run_id: &str,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
        parked: &ParkedCall,
    ) -> Result<Turn, FactoryError> {
        let output = ToolOutput::Denied(DECLINED_OUTPUT.to_owned());
        self.continue_parked(
            sink, run_id, thread, resource, system, prompt, parked, output,
        )
        .await
    }

    /// Answers a parked call that is no longer live (a restart replayed it from storage). An
    /// approve re-parks the same call with no model call; a decline posts the refusal to the
    /// model. `persisted_follow_up` decides which.
    pub async fn follow_up_persisted(
        &self,
        sink: &dyn EventSink,
        run_id: &str,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
        parked: &ParkedCall,
        approved: bool,
    ) -> Result<Turn, FactoryError> {
        match persisted_follow_up(approved) {
            PersistedFollowUp::RePark => Ok(self.repark(sink, run_id, thread, parked)),
            PersistedFollowUp::Refuse(refusal) => {
                let output = ToolOutput::Denied(refusal.to_owned());
                self.continue_parked(
                    sink, run_id, thread, resource, system, prompt, parked, output,
                )
                .await
            }
        }
    }

    /// The re-park: `agent_start` then `tool_approval_required` for the same call, and the run
    /// stays suspended. Recorded in `park-approval-cold.json`.
    fn repark(
        &self,
        sink: &dyn EventSink,
        run_id: &str,
        thread: &str,
        parked: &ParkedCall,
    ) -> Turn {
        let mut guard = OpenRun {
            guard: self.lifecycle.begin_run(thread, run_id),
            open: true,
        };
        guard.agent_end(true);
        let mut events = Vec::new();
        record(sink, &mut events, json!({"type": "agent_start"}));
        record(
            sink,
            &mut events,
            json!({
                "type": "tool_approval_required",
                "threadId": thread,
                "toolCallId": parked.id,
                "toolName": parked.name,
                "args": parked.input,
            }),
        );
        Turn {
            events,
            messages: Vec::new(),
            parked: Some(parked.clone()),
        }
    }

    /// Answers a parked call with its approval and runs the continuation with the output the
    /// original returns for the tool: `submit_plan` answers at approval, `ask_user` with `answer`.
    pub async fn approve_parked(
        &self,
        sink: &dyn EventSink,
        run_id: &str,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
        parked: &ParkedCall,
        answer: Option<&str>,
    ) -> Result<Turn, FactoryError> {
        let output = approved_output(&parked.name, answer).ok_or_else(|| {
            FactoryError::new(format!(
                "tool {} has no approved output for this answer",
                parked.name
            ))
        })?;
        self.continue_parked(
            sink,
            run_id,
            thread,
            resource,
            system,
            prompt,
            parked,
            ToolOutput::Json(output),
        )
        .await
    }

    /// Runs the continuation of a parked call with `output` as the call's result.
    pub async fn continue_parked(
        &self,
        sink: &dyn EventSink,
        run_id: &str,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
        parked: &ParkedCall,
        output: ToolOutput,
    ) -> Result<Turn, FactoryError> {
        let mut guard = OpenRun {
            guard: self.lifecycle.begin_run(thread, run_id),
            open: true,
        };
        let seed = continued_transcript(parked, output);
        self.drive(
            sink,
            &mut guard,
            (run_id, thread, resource),
            system,
            prompt,
            seed,
            Turn {
                events: Vec::new(),
                messages: Vec::new(),
                parked: None,
            },
            None,
        )
        .await
    }

    /// Runs the turn loop from `seed` and turns its outcome into events and rows.
    async fn drive(
        &self,
        sink: &dyn EventSink,
        guard: &mut OpenRun<L::Guard>,
        (run_id, thread, resource): (&str, &str, &str),
        system: &str,
        prompt: &UserTurn,
        seed: Vec<Message>,
        turn: Turn,
        queue: Option<&SignalQueue>,
    ) -> Result<Turn, FactoryError> {
        let Turn {
            mut events,
            mut messages,
            ..
        } = turn;
        let tools = Registry::new(suspend_tools()?)?.for_turn(None)?;
        let recorder = Recorder::new(
            self.model.clone(),
            thread,
            resource,
            run_id,
            &self.env,
            sink,
        );
        let adapter = Adapter {
            provider: &self.provider,
            env: &self.env,
            recorder: &recorder,
            model: self.model.clone(),
            failure: SyncCell::new(None),
        };
        let mut parked = None;
        let outcome = drive_turn_signaled(
            &adapter,
            &ParkAll,
            &Unrestricted,
            &HarnessWire {
                system,
                prompt,
                model: self.model.clone(),
            },
            TurnCall::new(&prompt.text, &tools),
            seed,
            &QueuedSignals {
                queue,
                delivery: &RecorderDelivery {
                    recorder: &recorder,
                    thread,
                    resource,
                },
            },
        )
        .await;
        let failure = adapter.failure.take();
        let stream_failed = recorder.stream_failed();
        let open_text = recorder.take_open_text();
        let (stream_events, stream_rows) = recorder.into_parts();
        events.extend(stream_events);
        messages.extend(stream_rows);

        match outcome {
            Ok(output) => {
                if output.parked.is_some() {
                    guard.agent_end(true);
                } else {
                    record(
                        sink,
                        &mut events,
                        json!({"type": "agent_end", "reason": "complete"}),
                    );
                    guard.agent_end(false);
                }
                parked = output.parked;
            }
            Err(TurnFailure::Other(_)) if stream_failed => {
                record(
                    sink,
                    &mut events,
                    json!({"type": "agent_end", "reason": "error"}),
                );
                guard.agent_end(false);
            }
            Err(TurnFailure::ApiCall { .. }) => {
                let Some(failure) = failure else {
                    return Err(FactoryError::new(
                        "provider call failed without a captured response",
                    ));
                };
                let ts = self.env.now_iso();
                record(
                    sink,
                    &mut events,
                    json!({"type": "error", "error": {
                        "name": "AI_APICallError",
                        "url": failure.url,
                        "requestBodyValues": failure.request,
                        "statusCode": failure.status,
                        "responseHeaders": failure.headers,
                        "responseBody": failure.body,
                        "isRetryable": is_retryable(failure.status),
                        "stack": format!("AI_APICallError: {}", failure.status),
                    }}),
                );
                let error_id = match open_text {
                    Some(text_id) => {
                        record(
                            sink,
                            &mut events,
                            json!({"type": "message_end", "id": text_id}),
                        );
                        text_id
                    }
                    None => self.env.new_id(),
                };
                messages.push(provider_error_row(
                    &self.model,
                    &error_id,
                    thread,
                    resource,
                    failure.status,
                    &failure.body,
                    &ts,
                ));
                record(
                    sink,
                    &mut events,
                    json!({"type": "agent_end", "reason": "error"}),
                );
                guard.agent_end(false);
            }
            Err(TurnFailure::Other(error)) => {
                return Err(error);
            }
            Err(TurnFailure::MissingApiKey) => {
                return Err(FactoryError::new("missing API key"));
            }
        }
        Ok(Turn {
            events,
            messages,
            parked,
        })
    }
}

/// The transcript a parked turn leaves once its call is continued: the parked step, then
/// `output` as its result.
fn continued_transcript(parked: &ParkedCall, output: ToolOutput) -> Vec<Message> {
    vec![
        Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: parked.id.clone(),
                name: parked.name.clone(),
                input: parked.input.clone(),
            }],
        },
        Message {
            role: Role::Tool,
            parts: vec![Part::ToolResult {
                id: parked.id.clone(),
                name: parked.name.clone(),
                input: parked.input.clone(),
                output,
            }],
        },
    ]
}

/// Delivers drained signals into the run's event stream and transcript, in drain order.
struct RecorderDelivery<'a, 'r, E: Env> {
    recorder: &'a Recorder<'r, E>,
    thread: &'a str,
    resource: &'a str,
}

impl<E: Env> SignalDelivery for RecorderDelivery<'_, '_, E> {
    fn deliver(&self, signals: &[QueuedSignal]) -> Result<(), FactoryError> {
        for signal in signals {
            self.recorder.emit(signal_event(signal));
            self.recorder.store(signal_row(signal, self.thread, self.resource));
        }
        Ok(())
    }
}
