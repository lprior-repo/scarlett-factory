//! One agent turn: user signal, provider call with retries, stream reduction, and run end.

use crate::env::Env;
use crate::messages::{provider_error_row, user_row, user_signal_event};
use crate::provider::{Provider, ProviderResponse, is_retryable, post_with_retry};
use crate::request::turn_body;
use crate::sse::data_events;
use crate::stream::{Ctx, Outcome, reduce};
use serde_json::{Value, json};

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

pub struct Runtime<P: Provider, E: Env, L: RunLifecycle> {
    pub provider: P,
    pub env: E,
    pub lifecycle: L,
}

impl<P: Provider, E: Env, L: RunLifecycle> Runtime<P, E, L> {
    /// Runs one user turn on a thread with no prior history.
    pub fn run_turn(
        &self,
        thread: &str,
        resource: &str,
        prompt: &str,
    ) -> Result<Turn, serde_json::Error> {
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
                messages.push(provider_error_row(
                    &error_id,
                    thread,
                    resource,
                    status,
                    &response_body,
                    &ts,
                ));
                events.push(json!({"type": "agent_end", "reason": "error"}));
                guard.agent_end(false);
            }
        }
        Ok(Turn { events, messages })
    }
}
