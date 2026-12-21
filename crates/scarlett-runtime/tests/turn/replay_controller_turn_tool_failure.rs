use std::cell::RefCell;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use scarlett_runtime::turn::controller_turn::{
    ApprovalDecision, ApprovalGate, Clock, IdSource, RowSink, ToolRunner, TurnConfig, TurnDeps,
    send_streaming,
};
use scarlett_runtime::turn::thread_history::ThreadHistory;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const CLOCK: &str = "2026-01-01T00:00:00.000Z";
const PROMPT: &str = "keep my prompt";

struct ScriptedProvider {
    chunks: Vec<Value>,
    bodies: RefCell<Vec<Value>>,
}

impl ChatProvider for ScriptedProvider {
    fn stream(&self, body: &Value, _cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        self.bodies.borrow_mut().push(body.clone());
        let chunks = self.chunks.clone();
        let iter = chunks.into_iter().map(|chunk| {
            if let Some(error) = chunk["fixtureReadFailure"].as_str() {
                return Err(FactoryError::new(error));
            }
            Ok(chunk)
        });
        Ok(ChatReply::Stream(Box::new(iter)))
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

impl ToolRunner for ScriptedTools {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        self.runs += 1;
        if let Some(message) = self.failures.get(self.runs - 1).filter(|m| !m.is_empty()) {
            return Err(FactoryError::new(message.clone()));
        }
        Ok(json!({"echoed": args["text"], "name": name}))
    }
}

#[derive(Default)]
struct ApproveAll;

impl ApprovalGate for ApproveAll {
    fn decide(
        &mut self,
        _call_id: &str,
        _name: &str,
        _args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        Ok(ApprovalDecision::Approved)
    }
}

struct FailingGate {
    message: String,
}

impl ApprovalGate for FailingGate {
    fn decide(
        &mut self,
        _call_id: &str,
        _name: &str,
        _args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        Err(FactoryError::new(self.message.clone()))
    }
}

struct CancelAfterFirst {
    cancel: CancelFlag,
    released: ApprovalDecision,
}

impl ApprovalGate for CancelAfterFirst {
    fn decide(
        &mut self,
        call_id: &str,
        _name: &str,
        _args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        if call_id != "call_0" {
            self.cancel.store(true, Ordering::Relaxed);
            return Ok(self.released.clone());
        }
        Ok(ApprovalDecision::Approved)
    }
}

#[derive(Default)]
struct SavedRows(Vec<Value>);

impl RowSink for SavedRows {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError> {
        self.0 = rows.to_vec();
        Ok(())
    }
}

struct FailingSink;

impl RowSink for FailingSink {
    fn save(&mut self, _rows: &[Value]) -> Result<(), FactoryError> {
        Err(FactoryError::new("sink unavailable"))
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
    result: Result<Vec<Value>, FactoryError>,
}

fn send_case(
    chunks: Vec<Value>,
    tools: &mut ScriptedTools,
    approval: &mut dyn ApprovalGate,
    sink: &mut dyn RowSink,
    cancel: CancelFlag,
) -> CaseOutcome {
    let config = test_config();
    let provider = ScriptedProvider {
        chunks,
        bodies: RefCell::new(Vec::new()),
    };
    let mut ids = CountingIds(0);
    let clock = FixedClock;
    let history = NoHistory;
    let mut events = Vec::new();
    let result = send_streaming(
        &config,
        PROMPT,
        TurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &clock,
            tools,
            approval,
            cancel,
            history: &history,
            sink,
        },
        &mut |event| events.push(event),
    );
    CaseOutcome {
        events,
        provider_calls: provider.bodies.borrow().len(),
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

#[test]
fn approved_tool_failure_persists_prompt_and_redacted_terminal_error() -> TestResult {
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
    let outcome = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel);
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

#[test]
fn malformed_tool_arguments_persist_typed_error_without_running_tool() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_1", "echo", "{\"te"),
        tool_call_chunk(0, "call_1", "echo", "xt\":x}"),
        finish_chunk(),
    ];
    let mut tools = ScriptedTools {
        runs: 0,
        failures: Vec::new(),
    };
    let mut approval = ApproveAll;
    let mut sink = SavedRows::default();
    let cancel = Arc::new(AtomicBool::new(false));
    let outcome = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel);
    let failure = outcome.result.err().ok_or("failed turn reported success")?;

    let [user, error] = sink.0.as_slice() else {
        return Err(format!("expected user and error rows, got {:?}", sink.0).into());
    };
    assert_eq!(user["content"]["parts"][0]["text"], PROMPT);
    assert_eq!(
        error["content"]["parts"][0]["error"],
        json!({"name": "ToolArgumentsError"})
    );
    assert_eq!(
        tools.runs, 0,
        "malformed arguments must never reach the tool"
    );
    assert_eq!(outcome.provider_calls, 1);
    assert_eq!(count_events(&outcome.events, "tool_start"), 0);
    assert_eq!(count_events(&outcome.events, "tool_input_end"), 1);
    assert_eq!(
        failure.to_string(),
        "tool call arguments are not JSON: expected value at line 1 column 9"
    );
    Ok(())
}

#[test]
fn failing_sink_on_tool_failure_propagates_sink_error() -> TestResult {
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
    let result = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel);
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

#[test]
fn cancellation_mid_tool_skips_persistence_entirely() -> TestResult {
    for released in [
        ApprovalDecision::Approved,
        ApprovalDecision::Denied {
            reason: "Tool call was not approved by the user".into(),
        },
        ApprovalDecision::Detached,
    ] {
        check_cancelled_gate(released)?;
    }
    Ok(())
}

fn check_cancelled_gate(released: ApprovalDecision) -> TestResult {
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
    let outcome = send_case(chunks, &mut tools, &mut gate, &mut sink, cancel);
    let error = outcome
        .result
        .err()
        .ok_or("cancellation reported as success")?;
    assert_eq!(error.to_string(), "controller turn cancelled");
    assert!(sink.0.is_empty(), "cancelled turn must persist nothing");
    assert_eq!(tools.runs, 1, "only the pre-cancellation call ran");
    assert_eq!(count_events(&outcome.events, "tool_end"), 1);
    assert_eq!(outcome.provider_calls, 1);
    Ok(())
}

#[test]
fn approval_gate_failure_persists_typed_error_without_running_tool() -> TestResult {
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
    let outcome = send_case(chunks, &mut tools, &mut gate, &mut sink, cancel);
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

#[test]
fn second_tool_failure_after_success_keeps_prior_live_state_and_redacts() -> TestResult {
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
    let outcome = send_case(chunks, &mut tools, &mut approval, &mut sink, cancel);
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

#[test]
fn yolo_mode_persists_successful_tool_prefix_before_later_failure() -> TestResult {
    let chunks = vec![
        tool_call_chunk(0, "call_0", "echo", "{\"text\":\"first\"}"),
        tool_call_chunk(1, "call_1", "boom", "{\"text\":\"second\"}"),
        finish_chunk(),
    ];
    let mut config = test_config();
    config.yolo = true;
    let provider = ScriptedProvider {
        chunks,
        bodies: RefCell::new(Vec::new()),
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
    let mut events = Vec::new();
    let error = send_streaming(
        &config,
        PROMPT,
        TurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &clock,
            tools: &mut tools,
            approval: &mut approval,
            cancel,
            history: &history,
            sink: &mut sink,
        },
        &mut |event| events.push(event),
    )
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
    assert_eq!(count_events(&events, "tool_end"), 1);
    Ok(())
}

#[test]
fn approved_tools_share_the_same_round_limit() -> TestResult {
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
    );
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
