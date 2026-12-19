use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::turn::FactoryError;
use crate::turn::provider::{ProviderReply, WireRequest};
use crate::turn::reply_source::ReplySource;
use crate::turn::responses_stream::StreamReducer;
use crate::turn::responses_wire::parse_responses_step;
use crate::turn::turn_loop::{
    Authorization, ToolAuthorizer, TurnFailure, Unrestricted, drive_turn_with,
};
use crate::turn::turn_messages::{Message, Part, Role};
use crate::turn::turn_registry::Registry;
use crate::turn::turn_tools::ToolSet;
use crate::turn::turn_wire::{ModelStep, TurnWire};
use futures_executor::block_on;
use serde_json::{Value, json};

use crate::harness::env::Env;
use crate::harness::messages::{provider_error_row, user_row, user_signal_event};
use crate::harness::provider::{Provider, ProviderResponse, is_retryable, retry_delay_ms};
use crate::harness::request::turn_body;
use crate::harness::stream::Recorder;

const RESPONSES_PATH: &str = "/v1/responses";

#[derive(Debug, PartialEq)]
pub struct Turn {
    pub events: Vec<Value>,
    pub messages: Vec<Value>,
}

pub trait RunLifecycle {
    type Guard: RunGuard;
    fn begin_run(&self, thread: &str, run_id: &str) -> Self::Guard;
}

pub trait RunGuard {
    fn agent_end(&mut self, suspended: bool);
}

pub struct Runtime<P: Provider, E: Env, L: RunLifecycle> {
    pub provider: P,
    pub env: E,
    pub lifecycle: L,
}

struct HttpFailure {
    url: String,
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
    request: Value,
}

struct ParkAll;

impl ToolAuthorizer for ParkAll {
    fn authorize(&self, _name: &str, _input: &Value) -> Authorization {
        Authorization::Park
    }
}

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
                    // Not fail-fast: the recorder owns error and response.failed
                    // frames (recording, payload retry, stream failure below).
                    reducer.push_observed(body.as_bytes(), self.recorder)?;
                    if let Some(error) = self.recorder.take_error() {
                        return Err(error);
                    }
                    if self.recorder.stream_failed() {
                        return Err(FactoryError::new("provider stream failed"));
                    }
                    if let Some(payload) = self.recorder.take_payload_error() {
                        let Some(ms) = retry_delay_ms(attempt) else {
                            return Err(FactoryError::new(payload.to_string()));
                        };
                        self.env.sleep_ms(ms);
                        attempt += 1;
                        continue;
                    }
                    // A stream without a terminal response is truncated, not a
                    // success: fail closed like the production reply source.
                    let completed = reducer.require_complete(self.recorder)?;
                    return Ok(ProviderReply {
                        status: 200,
                        body: completed,
                        raw: body,
                    });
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
                    let raw = body.clone();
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

impl<P: Provider, E: Env, L: RunLifecycle> Runtime<P, E, L> {
    pub fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        prompt: &str,
    ) -> Result<Turn, FactoryError> {
        let run_id = self.env.new_id();
        let mut guard = self.lifecycle.begin_run(thread, &run_id);
        let mut events = vec![json!({"type": "agent_start"})];
        let mut messages = Vec::new();

        let user_id = self.env.new_id();
        let ts = self.env.now_iso();
        events.push(json!({"type": "message_start",
            "message": user_signal_event(&user_id, prompt, &ts)}));
        events.push(json!({"type": "message_end", "id": user_id}));
        messages.push(user_row(&user_id, thread, resource, prompt, &ts));

        let tools = Registry::new(Vec::new())?.for_turn(None)?;
        let recorder = Recorder::new(thread, resource, &run_id, &self.env);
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
                    let reason = match output.finish_reason {
                        "length" | "content-filter" | "other" => output.finish_reason,
                        _ => "complete",
                    };
                    events.push(json!({"type": "agent_end", "reason": reason}));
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
                messages.push(provider_error_row(
                    &error_id,
                    thread,
                    resource,
                    failure.status,
                    &failure.body,
                    &ts,
                ));
                events.push(json!({"type": "agent_end", "reason": "error"}));
                guard.agent_end(false);
            }
            Err(TurnFailure::Other(error)) => return Err(error),
            Err(TurnFailure::MissingApiKey) => {
                return Err(FactoryError::new("missing API key"));
            }
        }
        Ok(Turn { events, messages })
    }
}
