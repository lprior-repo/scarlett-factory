//! Replays `tests/fixtures/kickoff.json`. Each case is a recording of the kickoff leg of
//! `#dispatchPendingStart` running against the shipped `@mastra/factory` dist
//! (`tests/capture/capture-kickoff.mjs`). The host below answers the sends and responds the recording
//! answered and records the same ops, so the trace and the outcome must match the recording exactly.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use factory_run_start::StartError;
use factory_run_start::kickoff::{KickoffRecord, run_kickoff};
use factory_run_start::request_context::{ContextInput, factory_request_context};
use factory_run_start::run_watch::{self, RunWatch, WatchConfig};
use factory_run_start::session::{
    AutoApproving, EndReason, KickoffSignal, RunError, RunHost, SendError, SessionContext,
    SignalAccepted, SignalAction, WatchEvent,
};
use mastra_contracts::factory_dispatch_errors::{
    FailureCode, is_terminal_failure, retry_at_ms, sanitize_dispatch_error,
};
use serde_json::{Value, json};

/// Cases that need the binding and session lookup (`requireSession`), recorded and replayed with
/// the session source instead.
const GATE_CASES: [&str; 3] = ["session_missing", "binding_missing", "no_owner"];
/// The clock every recording starts from; only deltas leave the replay.
const BASE_MS: i64 = 1_000_000;

/// The fake's futures never pend, so one poll resolves each.
fn run<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

struct ReplayHost {
    now: i64,
    /// Events the scripted send or respond emitted, in order; `next_event` drains them first.
    events: VecDeque<WatchEvent>,
    sends: VecDeque<Value>,
    /// One entry per `respond_approved` the recording made.
    responds: VecDeque<Value>,
    run_still_active: bool,
    stop_requested: bool,
    /// `consumeError` of the last send's wake output: the stream error `consumeStream` throws.
    consume_error: Option<String>,
    trace: Vec<Value>,
}

impl ReplayHost {
    fn new(input: &Value) -> Self {
        Self {
            now: BASE_MS,
            events: VecDeque::new(),
            sends: input["sends"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into(),
            responds: input["responds"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into(),
            run_still_active: input["runStillActive"].as_bool().unwrap_or(false),
            stop_requested: input["stopRequested"].as_bool().unwrap_or(false),
            trace: Vec::new(),
            consume_error: None,
        }
    }
}

/// One recorded session event. Unknown shapes are dropped, and the trace then fails to match.
fn watch_event(value: &Value) -> Option<WatchEvent> {
    match value["type"].as_str()? {
        "agent_start" => Some(WatchEvent::AgentStart),
        "agent_end" => Some(WatchEvent::AgentEnd(match value["reason"].as_str()? {
            "error" => EndReason::Error,
            "aborted" => EndReason::Aborted,
            other => EndReason::Other(other.to_owned()),
        })),
        "error" => Some(WatchEvent::Error(Some(RunError {
            message: value["errorMessage"].as_str()?.to_owned(),
            id: value["errorId"].as_str().map(str::to_owned),
            http_status: value["statusCode"].as_i64(),
            provider_auth: false,
        }))),
        "om_observation_failed" => Some(WatchEvent::OmFailure(
            value["error"].as_str().map(str::to_owned),
        )),
        "tool_suspended" => Some(WatchEvent::ToolSuspended {
            tool_name: value["toolName"].as_str()?.to_owned(),
            tool_call_id: value["toolCallId"].as_str()?.to_owned(),
        }),
        _ => None,
    }
}

/// The reply the recorded send gave, after its events were emitted.
fn reply(step: &Value) -> Result<Option<SignalAccepted>, SendError> {
    let accepted = |action, has_output| Ok(Some(SignalAccepted { action, has_output }));
    match step["reply"].as_str().unwrap_or_default() {
        "deliver" => accepted(SignalAction::Deliver, false),
        "wake" => accepted(
            SignalAction::Wake,
            step["output"].as_bool().unwrap_or(false),
        ),
        "other" => accepted(
            SignalAction::Other(step["action"].as_str().unwrap_or_default().to_owned()),
            false,
        ),
        "persisted-false" => Ok(None),
        "throw" => Err(SendError::Raw(
            step["message"].as_str().unwrap_or_default().to_owned(),
        )),
        "throw_factory" => {
            let code = step["code"].as_str().and_then(FailureCode::parse);
            let message = step["message"].as_str().unwrap_or_default();
            match code {
                Some(code) => Err(SendError::Dispatch(StartError::failed(code, message))),
                None => Err(SendError::Raw(
                    "recording has an unknown failure code".into(),
                )),
            }
        }
        other => Err(SendError::Raw(format!(
            "recording has unknown reply {other}"
        ))),
    }
}

impl RunHost for ReplayHost {
    fn now_ms(&self) -> i64 {
        self.now
    }

    fn session_context(&self) -> SessionContext {
        SessionContext::default()
    }

    async fn next_event(&mut self, within_ms: u64) -> Option<WatchEvent> {
        if let Some(event) = self.events.pop_front() {
            return Some(event);
        }
        self.now = self
            .now
            .saturating_add(i64::try_from(within_ms).unwrap_or(i64::MAX));
        None
    }

    fn run_still_active(&self) -> bool {
        self.run_still_active
    }

    async fn clear_stop_request(&mut self) -> Result<(), StartError> {
        self.trace.push(json!({"op": "clear_stop_request"}));
        Ok(())
    }

    async fn send_notification(
        &mut self,
        signal: &KickoffSignal,
    ) -> Result<Option<SignalAccepted>, SendError> {
        self.trace.push(json!({
            "op": "send",
            "sourceId": signal.source_id,
            "dedupeKey": signal.dedupe_key,
            "ifActive": "deliver",
            "ifIdle": "wake",
            "requestContext": signal.request_context,
        }));
        let step = self
            .sends
            .pop_front()
            .ok_or_else(|| SendError::Raw("recording has no scripted send".into()))?;
        self.events.extend(
            step["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(watch_event),
        );
        self.consume_error = step["consumeError"].as_str().map(str::to_owned);
        reply(&step)
    }

    async fn consume_wake_output(&mut self) -> Result<(), String> {
        self.trace.push(json!({"op": "consume_stream"}));
        match self.consume_error.take() {
            Some(message) => Err(message),
            None => Ok(()),
        }
    }

    async fn stop_requested(&mut self) -> bool {
        self.trace
            .push(json!({"op": "stop_requested", "value": self.stop_requested}));
        self.stop_requested
    }

    async fn respond_approved(
        &mut self,
        tool_call_id: &str,
        request_context: &Value,
    ) -> Result<(), StartError> {
        self.trace.push(json!({
            "op": "respond",
            "toolCallId": tool_call_id,
            "requestContext": request_context,
        }));
        let step = self
            .responds
            .pop_front()
            .ok_or_else(|| StartError::unknown("recording has no scripted respond"))?;
        self.events.extend(
            step["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(watch_event),
        );
        Ok(())
    }

    fn auto_approving(&mut self, _change: AutoApproving) {
        // The recording does not observe the shared auto-approving set; it is covered by unit tests.
    }

    fn abort(&mut self) {
        self.trace.push(json!({"op": "abort"}));
    }

    async fn sleep_ms(&mut self, ms: u64) {
        self.now = self
            .now
            .saturating_add(i64::try_from(ms).unwrap_or(i64::MAX));
    }
}

/// The `requestContext` the dispatcher builds from the session it resolved (`factoryRequestContext`).
fn request_context(context: &Value) -> Value {
    let field = |name: &str| context[name].as_str().unwrap_or_default();
    factory_request_context(&ContextInput {
        user_id: field("userId"),
        org_id: field("orgId"),
        session_id: field("sessionId"),
        thread_id: field("threadId"),
        resource_id: field("resourceId"),
        state: context["state"].clone(),
        identity_id: field("identityId"),
        owner_id: field("ownerId"),
        model_id: Some(field("modelId")),
        workspace: context["workspace"].clone(),
    })
}

/// The exit tool `autoApprovedExitTool` returns for the recorded stages: the capture board's `exec`
/// phase exits through `submit`, which is auto-approved.
fn auto_approved_tool(input: &Value) -> Option<String> {
    let exec = input["stages"]
        .as_array()?
        .iter()
        .any(|stage| stage.as_str() == Some("exec"));
    exec.then(|| "submit".to_owned())
}

/// The recording's `outcome` shape, built from the run's result the way `#dispatchPendingStart`
/// settles it: a stop completes, a failure records its code, sanitized message, and retry delay.
fn outcome(result: Result<(), StartError>, attempts: i64) -> Result<Value, String> {
    let (code, message) = match result {
        Ok(_) | Err(StartError::Stopped) => return Ok(json!({"outcome": "complete"})),
        Err(StartError::Unknown(message)) => (FailureCode::Unknown, message),
        Err(StartError::Failed { code, message, .. }) => (code, message),
    };
    let last_error = sanitize_dispatch_error(&message).map_err(|error| error.to_string())?;
    Ok(json!({
        "outcome": "fail",
        "failureCode": code.as_str(),
        "terminal": is_terminal_failure(attempts, code),
        "lastError": last_error,
        "availableAtDeltaMs": retry_at_ms(BASE_MS, attempts) - BASE_MS,
    }))
}

fn replay(case: &Value) -> Result<(), String> {
    let input = &case["input"];
    let timeout_ms = input["timeoutMs"].as_u64().unwrap_or(60_000);
    let attempts = input["attempts"].as_i64().unwrap_or(0);
    let mut host = ReplayHost::new(input);
    let mut watch = RunWatch::new(WatchConfig {
        label: "Factory kickoff run".into(),
        timeout_ms,
        auto_approved_tool: auto_approved_tool(input),
    });
    let record = KickoffRecord {
        id: "ps1".into(),
        message: "Start the work".into(),
        kickoff_key: "k1".into(),
        attempts,
    };
    let settled = run(run_kickoff(
        &mut host,
        &mut watch,
        &record,
        &request_context(&input["context"]),
        async |_: &mut ReplayHost, _: &RunWatch, _: &str| Ok(()),
    ));
    run_watch::close(&mut host, &mut watch);
    let result = settled.and_then(|settled| settled);
    let actual = json!({"trace": host.trace, "outcome": outcome(result, attempts)?});
    let expected = json!({"trace": case["trace"], "outcome": case["outcome"]});
    if actual == expected {
        Ok(())
    } else {
        Err(format!("recording {expected}, replay {actual}"))
    }
}

#[test]
fn kickoff_cases_match_the_recording() -> Result<(), String> {
    let recording: Value = serde_json::from_str(include_str!("fixtures/kickoff.json"))
        .map_err(|error| error.to_string())?;
    let cases = recording["cases"]
        .as_array()
        .ok_or("recording has no cases")?;
    let mut replayed = 0;
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        if GATE_CASES.contains(&name) {
            continue;
        }
        replay(case).map_err(|error| format!("{name}: {error}"))?;
        replayed += 1;
    }
    if replayed + GATE_CASES.len() != cases.len() {
        return Err("a recorded case was neither replayed nor a known gate case".into());
    }
    Ok(())
}
