//! One agent turn: user signal, provider call with retries, stream reduction, and run end.
<<<<<<< HEAD
//!
//! The turn loop is `factory-turn`'s `drive_turn_with`; this module supplies the Responses
//! wire, the provider adapter that streams each reply into the recorder, and the run's events.

use std::cell::RefCell;
use std::collections::BTreeMap;

use factory_turn::FactoryError;
use factory_turn::provider::{ProviderReply, WireRequest};
use factory_turn::reply_source::ReplySource;
use factory_turn::responses_stream::StreamReducer;
use factory_turn::responses_wire::parse_responses_step;
use factory_turn::turn_loop::{
    Authorization, ToolAuthorizer, TurnFailure, Unrestricted, drive_turn_with,
};
use factory_turn::turn_messages::{Message, Part, Role};
use factory_turn::turn_registry::Registry;
use factory_turn::turn_tools::ToolSet;
use factory_turn::turn_wire::{ModelStep, TurnWire};
use futures_executor::block_on;
use serde_json::{Value, json};

use crate::env::Env;
use crate::messages::{provider_error_row, user_row, user_signal_event};
use crate::provider::{Provider, ProviderResponse, is_retryable, retry_delay_ms};
use crate::request::turn_body;
use crate::stream::Recorder;

pub(crate) const RESPONSES_PATH: &str = "/v1/responses";
=======

use crate::env::Env;
use crate::messages::{provider_error_row, user_row, user_signal_event};
use crate::provider::{Provider, ProviderResponse, is_retryable, post_with_retry};
use crate::request::turn_body;
use crate::sse::data_events;
use crate::stream::{Ctx, Outcome, reduce};
use serde_json::{Value, json};
>>>>>>> origin/main

/// Events emitted and rows stored by one turn.
#[derive(Debug, PartialEq)]
pub struct Turn {
    pub events: Vec<Value>,
    pub messages: Vec<Value>,
}

/// Live-run bookkeeping the host owns (`LiveRunRegistry` in `factory-live-sessions`).
/// The turn registers at `agent_start` and reports its end through the guard.
pub trait RunLifecycle {
    type Guard: RunGuard;
    fn begin_run(&self, thread: &str, run_id: &str) -> Self::Guard;
}

pub trait RunGuard {
    /// `agent_end`; `suspended` keeps the run registered until resume or abort.
    fn agent_end(&mut self, suspended: bool);
}

<<<<<<< HEAD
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

=======
>>>>>>> origin/main
pub struct Runtime<P: Provider, E: Env, L: RunLifecycle> {
    pub provider: P,
    pub env: E,
    pub lifecycle: L,
}

<<<<<<< HEAD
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

/// The Responses wire of one harness turn. A turn parks at its first tool call, so the
/// model is called once per turn and the request carries only the prompt.
struct HarnessWire<'p> {
    prompt: &'p str,
}

impl TurnWire for HarnessWire<'_> {
    type Transcript = Vec<Message>;

    fn request(
        &self,
        _transcript: &Vec<Message>,
        _tools: &ToolSet,
    ) -> Result<WireRequest, FactoryError> {
        let body = turn_body(self.prompt).map_err(|error| FactoryError::new(error.to_string()))?;
        Ok(WireRequest {
            path: RESPONSES_PATH.to_owned(),
            headers: BTreeMap::new(),
            body,
        })
    }

    fn read(&self, reply: &Value) -> Result<ModelStep, FactoryError> {
        parse_responses_step(reply)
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

/// Serves each model request from the blocking provider and streams its body into the
/// recorder. A non-2xx reply is stored in `failure` and returned with its parsed body.
struct Adapter<'a, P: Provider, E: Env> {
    provider: &'a P,
    env: &'a E,
    recorder: &'a Recorder<'a, E>,
    failure: RefCell<Option<HttpFailure>>,
}

impl<P: Provider, E: Env> Adapter<'_, P, E> {
    fn exchange(&self, request: &WireRequest) -> Result<ProviderReply, FactoryError> {
        self.recorder.set_request(&request.body);
        let mut attempt = 1;
        loop {
            match self.provider.post_responses(&request.body) {
                ProviderResponse::Ok { body } => {
                    let mut reducer = StreamReducer::new();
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
                        self.env.sleep_ms(ms);
                        attempt += 1;
                        continue;
                    }
                    return Ok(ProviderReply {
                        status: 200,
                        body: completed,
                        raw: body,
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
                        self.env.sleep_ms(ms);
                        attempt += 1;
                        continue;
                    }
                    let parsed = match serde_json::from_str(&body) {
                        Ok(value) => value,
                        Err(_) => Value::String(body.clone()),
                    };
                    let raw = body.clone();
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
                        raw,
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
        std::future::ready(self.exchange(request))
    }
}

=======
>>>>>>> origin/main
impl<P: Provider, E: Env, L: RunLifecycle> Runtime<P, E, L> {
    /// Runs one user turn on a thread with no prior history.
    pub fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        prompt: &str,
<<<<<<< HEAD
    ) -> Result<Turn, FactoryError> {
        let run_id = self.env.new_id();
        self.run_turn_as(&run_id, thread, resource, prompt, || {})
    }

    /// Runs the turn under `run_id`, which the caller minted. `registered` runs once the
    /// lifecycle has the run.
    pub(crate) fn run_turn_as(
        &self,
        run_id: &str,
        thread: &str,
        resource: &str,
        prompt: &str,
        registered: impl FnOnce(),
    ) -> Result<Turn, FactoryError> {
        let mut guard = OpenRun {
            guard: self.lifecycle.begin_run(thread, run_id),
            open: true,
        };
        registered();
=======
    ) -> Result<Turn, serde_json::Error> {
        let run_id = self.env.new_id();
        let mut guard = self.lifecycle.begin_run(thread, &run_id);
>>>>>>> origin/main
        let mut events = vec![json!({"type": "agent_start"})];
        let mut messages = Vec::new();

        let user_id = self.env.new_id();
        let ts = self.env.now_iso();
        events.push(json!({"type": "message_start",
            "message": user_signal_event(&user_id, prompt, &ts)}));
        events.push(json!({"type": "message_end", "id": user_id}));
        messages.push(user_row(&user_id, thread, resource, prompt, &ts));

<<<<<<< HEAD
        let tools = Registry::new(Vec::new())?.for_turn(None)?;
        let recorder = Recorder::new(thread, resource, run_id, &self.env);
        let adapter = Adapter {
            provider: &self.provider,
            env: &self.env,
            recorder: &recorder,
            failure: RefCell::new(None),
        };
        let outcome = block_on(drive_turn_with(
            &adapter,
            &ParkAll,
            &Unrestricted,
            &HarnessWire { prompt },
            prompt,
            &tools,
        ));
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
                    events.push(json!({"type": "agent_end", "reason": "complete"}));
                    guard.agent_end(false);
                }
            }
            Err(TurnFailure::Other(_)) if stream_failed => {
                events.push(json!({"type": "agent_end", "reason": "error"}));
                guard.agent_end(false);
            }
            Err(TurnFailure::ApiCall { .. }) => {
                let Some(failure) = failure else {
                    return Err(FactoryError::new(
                        "provider call failed without a captured response",
                    ));
                };
                let ts = self.env.now_iso();
                events.push(json!({"type": "error", "error": {
                    "name": "AI_APICallError",
                    "url": failure.url,
                    "requestBodyValues": failure.request,
                    "statusCode": failure.status,
                    "responseHeaders": failure.headers,
                    "responseBody": failure.body,
                    "isRetryable": is_retryable(failure.status),
                    "stack": format!("AI_APICallError: {}", failure.status),
                }}));
                let error_id = match open_text {
                    Some(text_id) => {
                        events.push(json!({"type": "message_end", "id": text_id}));
                        text_id
                    }
                    None => self.env.new_id(),
                };
=======
        let body = turn_body(prompt)?;
        match post_with_retry(&self.provider, &self.env, &body) {
            ProviderResponse::Ok { body: sse } => {
                let sse = data_events(&sse)?;
                let ctx = Ctx {
                    thread,
                    resource,
                    run_id: &run_id,
                    env: &self.env,
                };
                let outcome = reduce(&ctx, &sse, &mut events, &mut messages)?;
                match outcome {
                    Outcome::Complete => {
                        events.push(json!({"type": "agent_end", "reason": "complete"}));
                        guard.agent_end(false);
                    }
                    Outcome::Parked => guard.agent_end(true),
                }
            }
            ProviderResponse::Http {
                url,
                status,
                headers,
                body: response_body,
            } => {
                let ts = self.env.now_iso();
                events.push(json!({"type": "error", "error": {
                    "name": "AI_APICallError",
                    "url": url,
                    "requestBodyValues": body,
                    "statusCode": status,
                    "responseHeaders": headers,
                    "responseBody": response_body,
                    "isRetryable": is_retryable(status),
                    "stack": format!("AI_APICallError: {status}"),
                }}));
                let error_id = self.env.new_id();
>>>>>>> origin/main
                messages.push(provider_error_row(
                    &error_id,
                    thread,
                    resource,
<<<<<<< HEAD
                    failure.status,
                    &failure.body,
=======
                    status,
                    &response_body,
>>>>>>> origin/main
                    &ts,
                ));
                events.push(json!({"type": "agent_end", "reason": "error"}));
                guard.agent_end(false);
            }
<<<<<<< HEAD
            Err(TurnFailure::Other(error)) => {
                return Err(error);
            }
            Err(TurnFailure::MissingApiKey) => {
                return Err(FactoryError::new("missing API key"));
            }
=======
>>>>>>> origin/main
        }
        Ok(Turn { events, messages })
    }
}
