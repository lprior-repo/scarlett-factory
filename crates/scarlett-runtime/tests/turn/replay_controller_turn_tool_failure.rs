use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::controller_chat::{
    AsyncChatProvider, AsyncChatReply, CancelFlag, TurnFuture,
};
use scarlett_runtime::turn::controller_turn::{
    ApprovalDecision, AsyncApprovalGate, AsyncEventSink, AsyncRowSink, AsyncToolRunner,
    AsyncTurnDeps, Clock, IdSource, InteractiveTool, RequestBudget, ToolPermission, TurnCompletion,
    TurnConfig, TurnTerminalReason, send_async_streaming,
};
use scarlett_runtime::turn::thread_history::ThreadHistory;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

/// Provider that serves a different chunk script on each provider call.
struct RoundsProvider {
    rounds: Vec<Vec<Value>>,
    bodies: Mutex<Vec<Value>>,
}

impl AsyncChatProvider for RoundsProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        _cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            let mut bodies = self
                .bodies
                .lock()
                .map_err(|_| FactoryError::new("provider body lock poisoned"))?;
            let index = bodies.len();
            bodies.push(body.clone());
            drop(bodies);
            let chunks = self
                .rounds
                .get(index)
                .cloned()
                .unwrap_or_else(|| vec![finish_chunk()]);
            Ok(AsyncChatReply::Stream(Box::pin(futures::stream::iter(
                chunks.into_iter().map(Ok),
            ))))
        })
    }
}

const CLOCK: &str = "2026-01-01T00:00:00.000Z";
const PROMPT: &str = "keep my prompt";

struct ScriptedProvider {
    chunks: Vec<Value>,
    bodies: Mutex<Vec<Value>>,
}

impl AsyncChatProvider for ScriptedProvider {
    fn stream<'a>(
        &'a self,
        body: &'a Value,
        _cancel: &'a CancelFlag,
    ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
        Box::pin(async move {
            self.bodies
                .lock()
                .map_err(|_| FactoryError::new("provider body lock poisoned"))?
                .push(body.clone());
            let chunks = self.chunks.clone().into_iter().map(|chunk| {
                if let Some(error) = chunk["fixtureReadFailure"].as_str() {
                    Err(FactoryError::new(error))
                } else {
                    Ok(chunk)
                }
            });
            Ok(AsyncChatReply::Stream(Box::pin(futures::stream::iter(
                chunks,
            ))))
        })
    }
}

trait ProviderCalls {
    fn call_count(&self) -> usize;
}

impl ProviderCalls for ScriptedProvider {
    fn call_count(&self) -> usize {
        self.bodies.lock().map(|bodies| bodies.len()).unwrap_or(0)
    }
}

impl ProviderCalls for RoundsProvider {
    fn call_count(&self) -> usize {
        self.bodies.lock().map(|bodies| bodies.len()).unwrap_or(0)
    }
}

struct CountingIds(usize);

impl IdSource for CountingIds {
    fn next_id(&mut self) -> String {
        self.0 += 1;
        format!("id-{}", self.0)
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> String {
        CLOCK.to_owned()
    }
}

struct ScriptedTools {
    runs: usize,
    failures: Vec<String>,
}

impl AsyncToolRunner for ScriptedTools {
    fn run<'a>(
        &'a mut self,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        Box::pin(async move {
            self.runs += 1;
            if let Some(message) = self.failures.get(self.runs - 1).filter(|m| !m.is_empty()) {
                return Err(FactoryError::new(message.clone()));
            }
            Ok(json!({"echoed": args["text"], "name": name}))
        })
    }
}

#[derive(Default)]
struct ApproveAll;

impl AsyncApprovalGate for ApproveAll {
    fn arm_interactive(&mut self, _call: &str, _name: &str) -> Result<String, FactoryError> {
        Ok("fixture-run".to_owned())
    }

    fn await_interactive<'a>(
        &'a mut self,
        _call: &'a str,
    ) -> TurnFuture<'a, Result<Option<Value>, FactoryError>> {
        Box::pin(async { Ok(Some(json!("yes"))) })
    }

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

struct FailingGate {
    message: String,
}

impl AsyncApprovalGate for FailingGate {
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
        let message = self.message.clone();
        Box::pin(async move { Err(FactoryError::new(message)) })
    }
}

struct CancelAfterFirst {
    cancel: CancelFlag,
    released: ApprovalDecision,
}

impl AsyncApprovalGate for CancelAfterFirst {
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
        call_id: &'a str,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        let cancel = Arc::clone(&self.cancel);
        let released = self.released.clone();
        Box::pin(async move {
            if call_id != "call_0" {
                cancel.store(true, Ordering::Relaxed);
                return Ok(released);
            }
            Ok(ApprovalDecision::Approved)
        })
    }
}

#[derive(Default)]
struct SavedRows(Vec<Value>);

impl AsyncRowSink for SavedRows {
    fn save<'a>(&'a mut self, rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            self.0 = rows.to_vec();
            Ok(())
        })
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

struct FailingSink;

impl AsyncRowSink for FailingSink {
    fn save<'a>(&'a mut self, _rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async { Err(FactoryError::new("sink unavailable")) })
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

#[derive(Default)]
struct NoHistory;

impl ThreadHistory for NoHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(Vec::new())
    }
}

fn test_config() -> TurnConfig {
    TurnConfig {
        model: "stub-model".to_owned(),
        provider: "stub".to_owned(),
        instructions: "be brief".to_owned(),
        logical_turn_id: "tool-failure-turn".to_owned(),
        thread_id: "thread-1".to_owned(),
        resource_id: "resource-1".to_owned(),
        tools: vec![json!({"type": "function", "function": {"name": "echo"}})],
        max_steps: 5,
        yolo: false,
    }
}

fn tool_call_chunk(index: u64, id: &str, name: &str, arguments: &str) -> Value {
    json!({
        "choices": [{"delta": {"tool_calls": [{
            "index": index,
            "id": id,
            "function": {"name": name, "arguments": arguments},
        }]}, "finish_reason": null}],
    })
}

fn finish_chunk() -> Value {
    json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]})
}

struct CaseOutcome {
    events: Vec<Value>,
    provider_calls: usize,
    result: Result<TurnCompletion, FactoryError>,
}

#[derive(Default)]
struct TestEvents(Vec<Value>);

impl AsyncEventSink for TestEvents {
    fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move {
            self.0.push(event);
            Ok(())
        })
    }
}

async fn send_case(
    chunks: Vec<Value>,
    tools: &mut dyn AsyncToolRunner,
    approval: &mut dyn AsyncApprovalGate,
    sink: &mut dyn AsyncRowSink,
    cancel: CancelFlag,
) -> CaseOutcome {
    let provider = ScriptedProvider {
        chunks,
        bodies: Mutex::new(Vec::new()),
    };
    send_with_provider(&provider, tools, approval, sink, cancel).await
}

async fn send_with_provider<P: AsyncChatProvider + ProviderCalls>(
    provider: &P,
    tools: &mut dyn AsyncToolRunner,
    approval: &mut dyn AsyncApprovalGate,
    sink: &mut dyn AsyncRowSink,
    cancel: CancelFlag,
) -> CaseOutcome {
    let config = test_config();
    let mut ids = CountingIds(0);
    let clock = FixedClock;
    let history = NoHistory;
    let mut events = TestEvents::default();
    let result = send_async_streaming(
        &config,
        PROMPT,
        AsyncTurnDeps {
            provider,
            ids: &mut ids,
            clock: &clock,
            tools,
            approval,
            cancel,
            history: &history,
            sink,
        },
        &mut events,
    )
    .await;
    let provider_calls = provider.call_count();
    CaseOutcome {
        events: events.0,
        provider_calls,
        result,
    }
}

fn assistant_message_ids(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|event| {
            event["type"] == json!("message_start")
                && event["message"]["role"] == json!("assistant")
        })
        .map(|event| event["message"]["id"].clone())
        .collect()
}

fn count_events(events: &[Value], kind: &str) -> usize {
    events
        .iter()
        .filter(|event| event["type"] == json!(kind))
        .count()
}

fn assert_live_closed_once(events: &[Value], id: &Value) -> TestResult {
    let starts = assistant_message_ids(events);
    assert_eq!(
        starts.len(),
        1,
        "expected exactly one assistant message_start"
    );
    assert_eq!(starts[0], *id, "assistant message_start id mismatch");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == json!("message_end") && event["id"] == *id)
            .count(),
        1,
        "assistant message_end must be emitted exactly once"
    );
    Ok(())
}

struct PolicyChanges {
    checks: usize,
    executions: usize,
    suspended: bool,
}

impl AsyncToolRunner for PolicyChanges {
    fn tool_permission<'a>(&'a mut self, _name: &'a str) -> TurnFuture<'a, ToolPermission> {
        self.checks += 1;
        let permission = if self.checks == 1 {
            ToolPermission::Ask
        } else {
            ToolPermission::Unavailable
        };
        Box::pin(async move { permission })
    }

    fn interactive<'a>(
        &'a mut self,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Option<InteractiveTool>> {
        let suspended = self.suspended;
        Box::pin(async move { suspended.then(|| InteractiveTool::Suspend(json!({}))) })
    }

    fn run<'a>(
        &'a mut self,
        _name: &'a str,
        _args: &'a Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        self.executions += 1;
        Box::pin(async { Ok(Value::Null) })
    }

    fn resume_interactive<'a>(
        &'a mut self,
        _name: &'a str,
        _payload: Value,
        answer: Value,
    ) -> TurnFuture<'a, Result<Value, FactoryError>> {
        self.executions += 1;
        Box::pin(async move { Ok(answer) })
    }
}

#[tokio::test]
async fn unavailable_policy_after_human_response_blocks_both_execution_paths() -> TestResult {
    for suspended in [false, true] {
        let mut tools = PolicyChanges {
            checks: 0,
            executions: 0,
            suspended,
        };
        let result = send_case(
            vec![tool_call_chunk(0, "call", "echo", "{}"), finish_chunk()],
            &mut tools,
            &mut ApproveAll,
            &mut SavedRows::default(),
            Arc::new(AtomicBool::new(false)),
        )
        .await;
        assert_eq!(tools.executions, 0);
        assert_eq!(
            count_events(
                &result.events,
                if suspended {
                    "tool_suspended"
                } else {
                    "tool_approval_required"
                }
            ),
            1
        );
        assert!(result.events.iter().any(|event| {
            event["type"] == "tool_end"
                && event["denied"] == true
                && event["result"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("permissions are unavailable"))
        }));
    }
    Ok(())
}

#[tokio::test]
async fn approved_tool_failure_persists_prompt_and_redacted_terminal_error() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_1", "boom", "{\"text\":\"x\"}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec!["boom raw internal detail 9f3a".to_owned()],
    };
    let mut approval = ApproveAll;
    let mut sink = SavedRows::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel).await;
    let failure = outcome.result.err().ok_or("failed turn reported success")?;

    let [user, error] = sink.0.as_slice() else {
        return Err(format!("expected user and error rows, got {:?}", sink.0).into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], PROMPT);
    assert_eq!(
        error["content"]["parts"][0]["error"],
        json!({"name": "ToolRunError"})
    );
    for row in &sink.0 {
        assert!(
            !row.to_string().contains("9f3a"),
            "persisted row leaked raw tool error detail: {row}"
        );
        assert!(
            !row.to_string().contains("boom raw internal detail"),
            "persisted row leaked raw tool error text: {row}"
        );
    }

    assert_eq!(failure.to_string(), "boom raw internal detail 9f3a");
    assert_eq!(tools.runs, 1, "tool must run exactly once, no retry");
    assert_eq!(outcome.provider_calls, 1, "provider must not be replayed");
    assert_eq!(count_events(&outcome.events, "tool_start"), 1);
    assert_eq!(
        count_events(&outcome.events, "tool_end"),
        0,
        "failed tool must never be labeled successful"
    );
    let ids = assistant_message_ids(&outcome.events);
    assert_live_closed_once(&outcome.events, &ids[0])?;
    Ok(())
}

#[tokio::test]
async fn failing_sink_on_tool_failure_propagates_sink_error() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_1", "boom", "{\"text\":\"x\"}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec!["boom raw internal detail 9f3a".to_owned()],
    };
    let mut approval = ApproveAll;
    let mut sink = FailingSink;
    let cancel = Arc::new(AtomicBool::new(false));
    let result = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel).await;
    let error = result
        .result
        .err()
        .ok_or("sink failure reported as success")?;
    assert_eq!(
        error.to_string(),
        "sink unavailable",
        "sink write failure must replace the original error"
    );
    assert_eq!(tools.runs, 1);
    Ok(())
}

#[tokio::test]
async fn cancellation_at_approval_saves_only_the_finished_tool() -> TestResult {
    for released in [
        ApprovalDecision::Approved,
        ApprovalDecision::Denied {
            reason: "Tool call was not approved by the user".into(),
        },
        ApprovalDecision::Detached,
    ] {
        check_cancelled_gate(released).await?;
    }
    Ok(())
}

async fn check_cancelled_gate(released: ApprovalDecision) -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_0", "echo", "{\"text\":\"first\"}"),
        tool_call_chunk(1, "call_1", "boom", "{\"text\":\"second\"}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: Vec::new(),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let mut sink = SavedRows::default();
    let mut gate = CancelAfterFirst {
        cancel: Arc::clone(&cancel),
        released,
    };
    let outcome = send_case(chunks, &mut tools, &mut gate, &mut sink, cancel).await;
    assert_eq!(outcome.result?.terminal, TurnTerminalReason::Aborted);
    let [user, assistant] = sink.0.as_slice() else {
        return Err(format!("expected user and assistant rows, got {:?}", sink.0).into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], PROMPT);
    let saved_calls: Vec<_> = assistant["content"]["parts"]
        .as_array()
        .ok_or("assistant parts missing")?
        .iter()
        .filter(|part| part["type"] == "tool-invocation")
        .map(|part| {
            (
                part["toolInvocation"]["toolCallId"].as_str(),
                part["toolInvocation"]["state"].as_str(),
            )
        })
        .collect();
    assert_eq!(saved_calls, [(Some("call_0"), Some("result"))]);
    assert!(!assistant.to_string().contains("not approved"));
    let ends: Vec<_> = outcome
        .events
        .iter()
        .filter(|event| event["type"] == "agent_end")
        .map(|event| event["reason"].as_str())
        .collect();
    assert_eq!(ends, [Some("aborted")]);
    let ids = assistant_message_ids(&outcome.events);
    assert_live_closed_once(&outcome.events, &ids[0])?;
    assert_eq!(tools.runs, 1, "only the pre-cancellation call ran");
    assert_eq!(count_events(&outcome.events, "tool_end"), 1);
    assert_eq!(outcome.provider_calls, 1);
    Ok(())
}

#[tokio::test]
async fn approval_gate_failure_persists_typed_error_without_running_tool() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_1", "boom", "{\"text\":\"x\"}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: Vec::new(),
    };
    let mut gate = FailingGate {
        message: "gate down 77".to_owned(),
    };
    let mut sink = SavedRows::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = send_case(chunks, &mut tools, &mut gate, &mut sink, cancel).await;
    let failure = outcome
        .result
        .err()
        .ok_or("approval failure reported as success")?;
    assert_eq!(failure.to_string(), "gate down 77");

    let [user, error] = sink.0.as_slice() else {
        return Err(format!("expected user and error rows, got {:?}", sink.0).into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], PROMPT);
    assert_eq!(
        error["content"]["parts"][0]["error"],
        json!({"name": "ApprovalGateError"})
    );
    for row in &sink.0 {
        assert!(
            !row.to_string().contains("gate down 77"),
            "persisted row leaked raw gate error: {row}"
        );
    }
    assert_eq!(tools.runs, 0, "gate failure must not run the tool");
    assert_eq!(outcome.provider_calls, 1);
    let ids = assistant_message_ids(&outcome.events);
    assert_live_closed_once(&outcome.events, &ids[0])?;
    Ok(())
}

#[tokio::test]
async fn second_tool_failure_after_success_keeps_prior_live_state_and_redacts() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_0", "echo", "{\"text\":\"first\"}"),
        tool_call_chunk(1, "call_1", "boom", "{\"text\":\"second\"}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec![String::new(), "boom raw internal detail 9f3a".to_owned()],
    };
    let mut approval = ApproveAll;
    let mut sink = SavedRows::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel).await;
    let failure = outcome.result.err().ok_or("failed turn reported success")?;

    let [user, prefix, error] = sink.0.as_slice() else {
        return Err(format!(
            "expected user, successful prefix, and error rows, got {:?}",
            sink.0
        )
        .into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], PROMPT);
    assert!(prefix["content"]["parts"].as_array().is_some_and(|parts| {
        parts.iter().any(|part| {
            part["type"] == "tool-invocation"
                && part["toolInvocation"]["state"] == "result"
                && part["toolInvocation"]["toolCallId"] == "call_0"
        })
    }));
    let reloaded = scarlett_runtime::turn::thread_history::chat_history(&sink.0)?;
    assert_eq!(reloaded[1]["tool_calls"][0]["id"], json!("call_0"));
    assert_eq!(reloaded[2]["tool_call_id"], json!("call_0"));
    assert_eq!(
        error["content"]["parts"][0]["error"],
        json!({"name": "ToolRunError"})
    );
    for row in &sink.0 {
        assert!(!row.to_string().contains("9f3a"), "raw error leaked: {row}");
    }
    assert_eq!(failure.to_string(), "boom raw internal detail 9f3a");
    assert_eq!(
        tools.runs, 2,
        "successful call ran once, failing call ran once, no retry"
    );
    assert_eq!(
        outcome.provider_calls, 1,
        "no provider replay after partial tool success"
    );
    let ends: Vec<&Value> = outcome
        .events
        .iter()
        .filter(|event| event["type"] == json!("tool_end"))
        .collect();
    assert_eq!(
        ends.len(),
        1,
        "only the successful call may be labeled ended"
    );
    assert_eq!(ends[0]["toolCallId"], json!("call_0"));
    assert_eq!(ends[0]["isError"], json!(false));
    let ids = assistant_message_ids(&outcome.events);
    assert_live_closed_once(&outcome.events, &ids[0])?;
    Ok(())
}

#[tokio::test]
async fn yolo_mode_persists_successful_tool_prefix_before_later_failure() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_0", "echo", "{\"text\":\"first\"}"),
        tool_call_chunk(1, "call_1", "boom", "{\"text\":\"second\"}"),
        finish_chunk(),
    ];
    let mut config = test_config();
    config.yolo = true;
    let provider = ScriptedProvider {
        chunks,
        bodies: Mutex::new(Vec::new()),
    };
    let mut ids = CountingIds(0);
    let clock = FixedClock;
    let history = NoHistory;
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec![String::new(), "boom raw internal detail 9f3a".to_owned()],
    };
    let mut approval = ApproveAll;
    let mut sink = SavedRows::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut events = TestEvents::default();
    let error = send_async_streaming(
        &config,
        PROMPT,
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
    .expect_err("the second tool fails");

    assert_eq!(error.to_string(), "boom raw internal detail 9f3a");
    assert_eq!(tools.runs, 2);
    let [user, prefix, terminal] = sink.0.as_slice() else {
        return Err(format!("expected user, prefix, and terminal rows, got {:?}", sink.0).into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], PROMPT);
    assert!(prefix["content"]["parts"].as_array().is_some_and(|parts| {
        parts.iter().any(|part| {
            part["type"] == "tool-invocation"
                && part["toolInvocation"]["state"] == "result"
                && part["toolInvocation"]["toolCallId"] == "call_0"
        })
    }));
    assert_eq!(
        terminal["content"]["parts"][0]["error"],
        json!({"name": "ToolRunError"})
    );
    let reloaded = scarlett_runtime::turn::thread_history::chat_history(&sink.0)?;
    assert_eq!(reloaded[1]["tool_calls"][0]["id"], json!("call_0"));
    assert_eq!(reloaded[2]["tool_call_id"], json!("call_0"));
    assert_eq!(count_events(&events.0, "tool_end"), 1);
    Ok(())
}

#[tokio::test]
async fn approved_tools_share_the_same_round_limit() -> TestResult {
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec![],
    };
    let outcome = send_case(
        vec![tool_call_chunk(0, "call_0", "echo", "{}"), finish_chunk()],
        &mut tools,
        &mut ApproveAll,
        &mut SavedRows::default(),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    outcome.result?;
    assert_eq!(outcome.provider_calls, 5);
    assert_eq!(tools.runs, 5);
    assert!(
        outcome
            .events
            .iter()
            .any(|event| event["type"] == "agent_end" && event["reason"] == "budget_exhausted")
    );
    Ok(())
}

#[tokio::test]
async fn malformed_arguments_go_back_to_the_model_without_running_the_tool() -> TestResult {
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec![],
    };
    let provider = RoundsProvider {
        rounds: vec![
            vec![
                tool_call_chunk(0, "call_1", "echo", "{\"te"),
                tool_call_chunk(0, "call_1", "echo", "xt\":x}"),
                finish_chunk(),
            ],
            vec![
                tool_call_chunk(0, "call_2", "echo", "{\"text\":\"ok\"}"),
                finish_chunk(),
            ],
            vec![json!({"choices":[{"delta":{"content":"done"},"finish_reason":"stop"}]})],
        ],
        bodies: Mutex::new(Vec::new()),
    };
    let outcome = send_with_provider(
        &provider,
        &mut tools,
        &mut ApproveAll,
        &mut SavedRows::default(),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    outcome.result?;

    let ends: Vec<_> = outcome
        .events
        .iter()
        .filter(|event| event["type"] == "tool_end")
        .map(|event| (event["toolCallId"].clone(), event["isError"].clone()))
        .collect();
    assert_eq!(
        ends,
        [
            (json!("call_1"), json!(true)),
            (json!("call_2"), json!(false))
        ]
    );
    assert_eq!(tools.runs, 1, "only the corrected call may run");
    assert_eq!(count_events(&outcome.events, "error"), 0);
    assert_eq!(count_events(&outcome.events, "tool_approval_required"), 1);

    let bodies = provider.bodies.lock().map_err(|_| "poisoned")?;
    let retry = bodies[1]["messages"].as_array().ok_or("no messages")?;
    let [.., call, result] = retry.as_slice() else {
        return Err("the retry has no tool result".into());
    };
    assert_eq!(call["tool_calls"][0]["function"]["arguments"], "{}");
    let content = result["content"].as_str().unwrap_or_default();
    assert!(content.contains("not valid JSON"), "{content}");
    Ok(())
}

#[tokio::test]
async fn endless_malformed_arguments_stop_at_the_round_limit() -> TestResult {
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec![],
    };
    let outcome = send_case(
        vec![
            tool_call_chunk(0, "call_0", "echo", "{oops"),
            finish_chunk(),
        ],
        &mut tools,
        &mut ApproveAll,
        &mut SavedRows::default(),
        Arc::new(AtomicBool::new(false)),
    )
    .await;
    outcome.result?;
    assert_eq!(outcome.provider_calls, 5);
    assert_eq!(tools.runs, 0);
    Ok(())
}

#[tokio::test]
async fn infrastructure_tool_failure_still_ends_the_turn() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_1", "echo", "{\"text\":\"x\"}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: vec!["worker stopped".to_owned()],
    };
    let mut approval = ApproveAll;
    let mut sink = SavedRows::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel).await;
    let failure = outcome.result.err().ok_or("failed turn reported success")?;
    assert_eq!(failure.to_string(), "worker stopped");
    assert_eq!(
        outcome
            .events
            .iter()
            .filter(|event| event["type"] == "tool_end")
            .count(),
        0,
        "infrastructure failure must not become a tool result"
    );
    assert_eq!(tools.runs, 1);
    assert_eq!(outcome.provider_calls, 1);
    Ok(())
}
