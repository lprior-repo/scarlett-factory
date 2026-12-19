use super::*;
use crate::turn::approval_park::{
    ApprovalHub, Field, GateScope, ParkWait, ParkingApprovalGate, Response,
};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

const CLOCK: &str = "2026-01-01T00:00:00.000Z";
const GATE_TIMEOUT: Duration = Duration::from_secs(5);

struct FakeProvider {
    steps: Vec<Vec<Value>>,
    bodies: RefCell<Vec<Value>>,
    calls: Cell<usize>,
    cancel: CancelFlag,
}

impl ChatProvider for FakeProvider {
    fn stream(&self, body: &Value, _cancel: &CancelFlag) -> Result<ChatReply, FactoryError> {
        self.bodies.borrow_mut().push(body.clone());
        let index = self.calls.get();
        self.calls.set(index + 1);
        let chunks = self
            .steps
            .get(index)
            .cloned()
            .ok_or_else(|| FactoryError::new("provider script exhausted"))?;
        let cancel = Arc::clone(&self.cancel);
        Ok(ChatReply::Stream(Box::new(chunks.into_iter().map(
            move |chunk| {
                if chunk.get("_cancel").is_some() {
                    cancel.store(true, Ordering::Relaxed);
                }
                Ok(chunk)
            },
        ))))
    }
}

struct SeqIds(Cell<usize>);

impl IdSource for SeqIds {
    fn next_id(&mut self) -> String {
        let id = format!("id-{}", self.0.get());
        self.0.set(self.0.get() + 1);
        id
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> String {
        CLOCK.to_owned()
    }
}

struct EchoTools {
    runs: usize,
    cancel_after: Option<usize>,
    cancel: CancelFlag,
}

impl ToolRunner for EchoTools {
    fn run(&mut self, name: &str, args: &Value) -> Result<Value, FactoryError> {
        self.runs += 1;
        if self.cancel_after == Some(self.runs) {
            self.cancel.store(true, Ordering::Relaxed);
        }
        match name {
            "echo" => Ok(json!({"echoed": args["text"]})),
            other => Err(FactoryError::new(format!("unknown tool {other}"))),
        }
    }
}

struct NoHistory;

impl ThreadHistory for NoHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
        Ok(Vec::new())
    }
}

struct SavedRows {
    saves: usize,
}

impl RowSink for SavedRows {
    fn save(&mut self, rows: &[Value]) -> Result<(), FactoryError> {
        assert!(!rows.is_empty());
        self.saves += 1;
        Ok(())
    }
}

struct AutoApprove {
    decisions: usize,
}

impl ApprovalGate for AutoApprove {
    fn decide(
        &mut self,
        _call_id: &str,
        _name: &str,
        _args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        self.decisions += 1;
        Ok(ApprovalDecision::Approved)
    }
}

struct DenyGate {
    decisions: usize,
    reason: String,
}

impl ApprovalGate for DenyGate {
    fn decide(
        &mut self,
        _call_id: &str,
        _name: &str,
        _args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        self.decisions += 1;
        Ok(ApprovalDecision::Denied {
            reason: self.reason.clone(),
        })
    }
}

fn tool_chunk(id: &str, args: &str) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": id, "function": {"name": "echo", "arguments": args}},
    ]}}]})
}

fn two_call_chunk(first: &str, second: &str, args: &str) -> Value {
    json!({"choices": [{"delta": {"tool_calls": [
        {"index": 0, "id": first, "function": {"name": "echo", "arguments": args}},
        {"index": 1, "id": second, "function": {"name": "echo", "arguments": args}},
    ]}}]})
}

fn text_chunk(text: &str) -> Value {
    json!({"choices": [{"delta": {"content": text}}]})
}

fn cancel_chunk(text: &str) -> Value {
    json!({"_cancel": true, "choices": [{"delta": {"content": text}}]})
}

fn config(instructions: &str, max_steps: usize, yolo: bool) -> TurnConfig {
    TurnConfig {
        model: "test-model".to_owned(),
        provider: "test-provider".to_owned(),
        instructions: instructions.to_owned(),
        thread_id: "t1".to_owned(),
        resource_id: "r1".to_owned(),
        tools: Vec::new(),
        max_steps,
        yolo,
    }
}

fn end_reason(events: &[Value]) -> Option<&str> {
    events
        .iter()
        .rev()
        .find(|event| event["type"] == json!("agent_end"))
        .and_then(|event| event["reason"].as_str())
}

fn messages_of(body: &Value) -> &[Value] {
    body["messages"]
        .as_array()
        .expect("request carries messages")
        .as_slice()
}

fn drive(
    provider: &FakeProvider,
    config: &TurnConfig,
    gate: &mut dyn ApprovalGate,
    tools: &mut EchoTools,
    sink: &mut SavedRows,
    cancel: &CancelFlag,
    events: &mut Vec<Value>,
) -> Result<Vec<Value>, FactoryError> {
    let mut ids = SeqIds(Cell::new(0));
    let clock = FixedClock;
    let history = NoHistory;
    let deps = TurnDeps {
        provider,
        ids: &mut ids,
        clock: &clock,
        tools,
        approval: gate,
        cancel: Arc::clone(cancel),
        history: &history,
        sink,
    };
    send_streaming(config, "hi", deps, &mut |event| events.push(event))
}

fn tool_rounds(count: usize, args: &str) -> Vec<Vec<Value>> {
    (0..count)
        .map(|i| vec![tool_chunk(&format!("c{i}"), args)])
        .collect()
}

#[test]
fn controller_request_at_byte_budget_is_sent_and_one_byte_over_is_rejected()
-> Result<(), FactoryError> {
    let mut request = build_chat_request("test-model", &[], &[]);
    request["messages"] = json!([
        {"role": "system", "content": ""},
        {"role": "user", "content": "hi"},
    ]);
    let empty_instructions_bytes = crate::turn::thread_history::serialized_size(&request)?;
    let limit_bytes = CONTROLLER_REQUEST_TOKEN_BUDGET * REQUEST_BYTES_PER_ESTIMATED_TOKEN;
    let instruction_len = limit_bytes
        .checked_sub(empty_instructions_bytes)
        .ok_or_else(|| FactoryError::new("base request exceeds controller byte budget"))?;

    let run = |instructions: String| -> Result<(usize, Vec<Value>), FactoryError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = FakeProvider {
            steps: vec![vec![text_chunk("ok")]],
            bodies: RefCell::new(Vec::new()),
            calls: Cell::new(0),
            cancel: Arc::clone(&cancel),
        };
        let mut gate = AutoApprove { decisions: 0 };
        let mut tools = EchoTools {
            runs: 0,
            cancel_after: None,
            cancel: Arc::clone(&cancel),
        };
        let mut sink = SavedRows { saves: 0 };
        let config = config(&instructions, 1, true);
        let mut events = Vec::new();
        drive(
            &provider,
            &config,
            &mut gate,
            &mut tools,
            &mut sink,
            &cancel,
            &mut events,
        )?;
        Ok((provider.calls.get(), events))
    };

    let (calls, events) = run("I".repeat(instruction_len))?;
    assert_eq!(calls, 1, "the exact byte limit is accepted");
    assert_eq!(end_reason(&events), Some("complete"));

    let (calls, events) = run("I".repeat(instruction_len + 1))?;
    assert_eq!(
        calls, 0,
        "the first byte over limit is rejected before send"
    );
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    Ok(())
}

#[test]
fn request_budget_rounds_byte_estimates_up_and_rejects_overflowing_inputs() {
    assert_eq!(remaining_request_budget(2, 6), Some(0));
    assert_eq!(remaining_request_budget(2, 7), None);

    let limit_bytes = CONTROLLER_REQUEST_TOKEN_BUDGET * REQUEST_BYTES_PER_ESTIMATED_TOKEN;
    assert_eq!(
        remaining_request_budget(CONTROLLER_REQUEST_TOKEN_BUDGET, limit_bytes),
        Some(0),
    );
    assert_eq!(
        remaining_request_budget(CONTROLLER_REQUEST_TOKEN_BUDGET, limit_bytes + 1),
        None,
    );
    assert_eq!(remaining_request_budget(0, 0), Some(0));
    assert_eq!(
        remaining_request_budget(CONTROLLER_REQUEST_TOKEN_BUDGET, usize::MAX),
        None
    );
    assert_eq!(
        remaining_request_budget(usize::MAX, usize::MAX),
        Some(usize::MAX - usize::MAX.div_ceil(REQUEST_BYTES_PER_ESTIMATED_TOKEN)),
    );
}
#[test]
fn cumulative_budget_exhausts_early_with_approvals() {
    let instructions = "I".repeat(30_000);
    let args = json!({"text": "x".repeat(6_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let config = config(&instructions, 50, false);
    let mut events = Vec::new();
    let rows = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        &mut events,
    )
    .expect("turn exits through the budget break");
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    let calls = provider.calls.get();
    assert!(
        (2..=20).contains(&calls),
        "cumulative charging must exhaust before max_steps, got {calls} calls"
    );
    assert_eq!(
        gate.decisions, calls,
        "every tool round must consult the gate"
    );
    assert_eq!(tools.runs, calls);
    assert_eq!(sink.saves, 1);
    assert!(!rows.is_empty());
    let bodies = provider.bodies.borrow();
    assert_eq!(bodies.len(), calls);
    for (round, body) in bodies.iter().enumerate() {
        assert_eq!(
            messages_of(body).len(),
            2 + 2 * round,
            "round {round} must carry the accumulated chat exactly once"
        );
    }
    let last = messages_of(bodies.last().expect("bodies"));
    let tool_rows = last.iter().filter(|m| m["role"] == json!("tool")).count();
    assert_eq!(tool_rows, calls - 1);
}

#[test]
fn exhausted_budget_never_consults_gate_in_yolo() {
    let instructions = "I".repeat(30_000);
    let args = json!({"text": "x".repeat(6_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let config = config(&instructions, 50, true);
    let mut events = Vec::new();
    drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        &mut events,
    )
    .expect("turn exits through the budget break");
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    let calls = provider.calls.get();
    assert!((2..=20).contains(&calls), "exhaustion needs {calls} calls");
    assert_eq!(gate.decisions, 0, "yolo must skip the approval gate");
    assert_eq!(tools.runs, calls);
    assert_eq!(sink.saves, 1);
}

#[test]
fn declined_calls_still_charge_cumulatively() {
    let instructions = "I".repeat(30_000);
    let args = json!({"text": "x".repeat(6_000)}).to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: tool_rounds(50, &args),
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = DenyGate {
        decisions: 0,
        reason: "nope".to_owned(),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let config = config(&instructions, 50, false);
    let mut events = Vec::new();
    drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        &mut events,
    )
    .expect("turn exits through the budget break");
    assert_eq!(end_reason(&events), Some("budget_exhausted"));
    let calls = provider.calls.get();
    assert!(
        (2..=12).contains(&calls),
        "declines must keep charging, got {calls}"
    );
    assert_eq!(gate.decisions, calls);
    assert_eq!(tools.runs, 0, "declined tools never run");
    assert_eq!(sink.saves, 1);
    let bodies = provider.bodies.borrow();
    let last = messages_of(bodies.last().expect("bodies"));
    let declined = last
        .iter()
        .filter(|m| m["role"] == json!("tool"))
        .last()
        .expect("a declined tool row");
    assert_eq!(declined["content"], json!("nope"));
}

#[test]
fn cancellation_mid_stream_ends_aborted_with_partial_text() {
    let cancel = Arc::new(AtomicBool::new(false));
    let provider = FakeProvider {
        steps: vec![vec![text_chunk("partial"), cancel_chunk("more")]],
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let config = config("sys", 10, false);
    let mut events = Vec::new();
    let rows = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        &mut events,
    )
    .expect("aborted turn still returns rows");
    assert_eq!(end_reason(&events), Some("aborted"));
    assert_eq!(provider.calls.get(), 1);
    assert_eq!(gate.decisions, 0);
    assert_eq!(tools.runs, 0);
    assert_eq!(sink.saves, 1);
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("partialmore"))
    );
}

#[test]
fn cancellation_before_second_call_stops_without_persisting() {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![two_call_chunk("c0", "c1", &args)]],
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut gate = AutoApprove { decisions: 0 };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: Some(1),
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let config = config("sys", 10, false);
    let mut events = Vec::new();
    let error = drive(
        &provider,
        &config,
        &mut gate,
        &mut tools,
        &mut sink,
        &cancel,
        &mut events,
    )
    .expect_err("cancellation must fail the turn");
    assert!(error.to_string().contains("controller turn cancelled"));
    assert_eq!(provider.calls.get(), 1);
    assert_eq!(gate.decisions, 1);
    assert_eq!(tools.runs, 1, "the second call never starts");
    assert_eq!(sink.saves, 0, "a cancelled turn persists nothing");
}

#[test]
fn parked_approval_keeps_round_state_and_completes() {
    check_parked_rounds(2, false);
}

#[test]
fn last_round_cannot_restart_after_approval_or_bypass() {
    check_parked_rounds(1, false);
    check_parked_rounds(1, true);
}

fn check_parked_rounds(limit: usize, yolo: bool) {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![tool_chunk("c0", &args)], vec![text_chunk("done")]],
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let mut events = Vec::new();
    let config = config("sys", limit, yolo);
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let rows = std::thread::scope(|scope| {
        if yolo {
            hub.close().expect("bypass must not need a live gate");
        } else {
            scope.spawn(|| {
                let parked = hub.wait_for_parked_within(1, GATE_TIMEOUT);
                let response = hub.respond_to_approval(Response {
                    decision: Some("approve"),
                    call: Some("c0"),
                    thread: Some("t1"),
                    run: Some("r1"),
                    decline_reason: None,
                });
                if !matches!(parked, Ok(ParkWait::Parked)) {
                    hub.close().expect("close timed-out gate");
                }
                assert!(matches!(parked, Ok(ParkWait::Parked)));
                assert_eq!(
                    response.expect("approval response"),
                    json!({"accepted":true})
                );
            });
        }
        drive(
            &provider,
            &config,
            &mut gate,
            &mut tools,
            &mut sink,
            &cancel,
            &mut events,
        )
    })
    .expect("turn settles");
    assert_eq!(provider.calls.get(), limit);
    assert_eq!(tools.runs, 1);
    assert_eq!(sink.saves, 1);
    if limit == 1 {
        assert_eq!(end_reason(&events), Some("budget_exhausted"));
        assert!(!rows.is_empty());
        return;
    }
    assert_eq!(end_reason(&events), Some("complete"));
    let bodies = provider.bodies.borrow();
    let last = messages_of(&bodies[1]);
    assert_eq!(
        last.len(),
        4,
        "the resumed request carries the full prior chat"
    );
    assert_eq!(last[2]["tool_calls"][0]["id"], json!("c0"));
    assert_eq!(last[3]["tool_call_id"], json!("c0"));
    assert!(
        last[3]["content"]
            .as_str()
            .is_some_and(|content| content.contains("hello"))
    );
    assert!(!rows.is_empty());
}

#[test]
fn parked_approval_cancelled_releases_gate_and_stops_turn() {
    let cancel = Arc::new(AtomicBool::new(false));
    let args = json!({"text": "hello"}).to_string();
    let provider = FakeProvider {
        steps: vec![vec![tool_chunk("c0", &args)]],
        bodies: RefCell::new(Vec::new()),
        calls: Cell::new(0),
        cancel: Arc::clone(&cancel),
    };
    let mut tools = EchoTools {
        runs: 0,
        cancel_after: None,
        cancel: Arc::clone(&cancel),
    };
    let mut sink = SavedRows { saves: 0 };
    let mut events = Vec::new();
    let config = config("sys", 10, false);
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), "t1", "r1");
    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            let parked = hub.wait_for_parked_within(1, GATE_TIMEOUT);
            cancel.store(true, Ordering::Relaxed);
            let released = hub.cancel(&GateScope {
                call: None,
                thread: Field::Is("t1"),
                run: Field::Is("r1"),
            });
            if !matches!(parked, Ok(ParkWait::Parked)) {
                hub.close().expect("close timed-out gate");
            }
            assert!(matches!(parked, Ok(ParkWait::Parked)));
            assert_eq!(released.expect("cancel gate"), vec!["c0".to_owned()]);
        });
        drive(
            &provider,
            &config,
            &mut gate,
            &mut tools,
            &mut sink,
            &cancel,
            &mut events,
        )
    });
    let error = outcome.expect_err("cancellation must fail the parked turn");
    assert!(error.to_string().contains("controller turn cancelled"));
    assert_eq!(provider.calls.get(), 1);
    assert_eq!(tools.runs, 0, "the cancelled call never runs");
    assert_eq!(sink.saves, 0);
}
