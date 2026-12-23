use std::error::Error;
use std::future::{Future, ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::approval_park::{
    ApprovalHub, ApprovalRegistry, Field, GateScope, ParkWait, ParkingApprovalGate, Response,
    Resume,
};
use scarlett_runtime::turn::controller_turn::{ApprovalDecision, AsyncApprovalGate};
use scarlett_runtime::turn::provider::{AsyncProvider, ProviderReply, WireRequest};
use scarlett_runtime::turn::turn_loop::{
    Authorization, Resume as TurnResume, ToolAuthorizer, Unrestricted, drive_turn, resume_turn,
};
use scarlett_runtime::turn::turn_registry::{Registry, TurnTools};
use scarlett_runtime::turn::turn_tools::{Tool, ToolFuture, ToolHandler};
use scarlett_runtime::turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const SCENARIO_COUNT: usize = 24;
const THREAD: &str = "<thread>";
const TOOL: &str = "echo";
const DECLINED: &str = "Tool call was not approved by the user";

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

fn response_from(args: &Value) -> Response<'_> {
    Response {
        decision: str_arg(args, "decision"),
        call: str_arg(args, "toolCallId"),
        thread: str_arg(args, "threadId"),
        run: str_arg(args, "runId"),
        decline_reason: None,
    }
}

fn run_op(registry: &mut ApprovalRegistry, op: &str, args: &Value) -> Result<Value, String> {
    match op {
        "ctrlRespond" => Ok(registry.respond(response_from(args))),
        "respond" => Ok(registry.respond(Response {
            thread: str_arg(args, "threadId"),
            ..response_from(args)
        })),
        "isArmed" => Ok(json!(registry.is_armed(
            str_arg(args, "toolCallId"),
            Some(str_arg(args, "threadId").unwrap_or(THREAD)),
            str_arg(args, "runId"),
        ))),
        "list" => Ok(Value::Array(
            registry
                .parked()
                .into_iter()
                .map(|(call, tool, thread, run, _)| {
                    json!({ "toolCallId": call, "toolName": tool, "threadId": thread, "runId": run })
                })
                .collect(),
        )),
        "claim" => Ok(registry.claim_suspension(
            str_arg(args, "toolCallId"),
            Some(THREAD),
            str_arg(args, "runId"),
        )),
        "resume" => {
            registry.respond_to_suspension(
                args["resumeData"].clone(),
                str_arg(args, "toolCallId"),
                Some(THREAD),
                str_arg(args, "runId"),
            );
            Ok(json!("returned"))
        }
        "hasSusp" => Ok(json!(registry.has_suspension(
            str_arg(args, "toolCallId").unwrap_or_default(),
            THREAD,
            str_arg(args, "runId").unwrap_or_default(),
        ))),
        other => Err(format!("unknown captured op {other}")),
    }
}

fn resume_json(resume: &Resume) -> Value {
    json!({ "runId": resume.run, "toolCallId": resume.call, "resumeData": resume.data })
}

fn decision_label(decision: Option<&ApprovalDecision>) -> &'static str {
    match decision {
        Some(ApprovalDecision::Approved) => "approve",
        Some(ApprovalDecision::Denied { .. }) => "decline",
        Some(ApprovalDecision::Detached) => "detached",
        None => "pending",
    }
}

fn replay(scenario: &Value) -> TestResult {
    let name = scenario["name"].as_str().unwrap_or_default();
    let hub = ApprovalHub::default();
    let arms = scenario["gates"].as_array().cloned().unwrap_or_default();
    hub.with_state(|registry| {
        for slot in &arms {
            let call = slot["toolCallId"].as_str().unwrap_or_default();
            let run = slot["runId"].as_str().unwrap_or_default();
            registry.arm(call, TOOL, THREAD, run, &Value::Null);
        }
        for (call, run) in suspensions(scenario) {
            registry.register_suspension(&call, THREAD, &run);
        }
    })?;
    let ops = scenario["ops"].as_array().cloned().unwrap_or_default();
    for (index, record) in ops.iter().enumerate() {
        let op = record["op"].as_str().unwrap_or_default();
        let args = &record["args"];
        let got = hub
            .with_state(|registry| run_op(registry, op, args))?
            .map_err(|e| format!("{name} op {index}: {e}"))?;
        let want = match record.get("error") {
            Some(error) => return Err(format!("{name} op {index}: JS threw {error}").into()),
            None => &record["out"],
        };
        if &got != want {
            return Err(format!("{name} op {index} {op}: got {got}, JS returned {want}").into());
        }
    }
    for slot in &arms {
        let call = slot["toolCallId"].as_str().unwrap_or_default();
        let run = slot["runId"].as_str().unwrap_or_default();
        let want = slot["decision"].as_str().unwrap_or_default();
        let got = hub.with_state(|registry| {
            decision_label(registry.decision_for(call, THREAD, run)).to_owned()
        })?;
        if got != want {
            return Err(format!("{name} gate {call}/{run}: got {got}, JS decided {want}").into());
        }
    }
    let want_resumes = scenario["resumeCalls"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let got_resumes: Vec<Value> =
        hub.with_state(|registry| registry.resumes().iter().map(resume_json).collect())?;
    if got_resumes != want_resumes {
        return Err(format!("{name}: resumes {got_resumes:?}, JS sent {want_resumes:?}").into());
    }
    Ok(())
}

fn suspensions(scenario: &Value) -> Vec<(String, String)> {
    scenario["suspensions"]
        .as_array()
        .map(|pairs| {
            pairs
                .iter()
                .filter_map(|p| Some((p[0].as_str()?.to_owned(), p[1].as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn declined() -> ApprovalDecision {
    ApprovalDecision::Denied {
        reason: DECLINED.to_owned(),
    }
}

struct ResumeScript {
    steps: Vec<Value>,
    next: AtomicUsize,
}

impl ResumeScript {
    fn new(steps: Vec<Value>) -> Self {
        Self {
            steps,
            next: AtomicUsize::new(0),
        }
    }

    fn reply(&self) -> Result<ProviderReply, FactoryError> {
        let index = self.next.fetch_add(1, Ordering::SeqCst);
        let step = self
            .steps
            .get(index)
            .ok_or_else(|| FactoryError::new("provider script exhausted"))?;
        let body = json!({
            "id": "msg_x",
            "type": "message",
            "role": "assistant",
            "model": "claude-test",
            "content": step["content"],
            "stop_reason": step["stop"],
            "stop_sequence": null,
            "usage": {"input_tokens": 3, "output_tokens": 2},
        });
        Ok(ProviderReply {
            status: 200,
            raw: body.to_string(),
            body,
        })
    }
}

impl AsyncProvider for ResumeScript {
    fn send(
        &self,
        _request: &WireRequest,
    ) -> impl Future<Output = Result<ProviderReply, FactoryError>> + Send {
        ready(self.reply())
    }
}

struct ParkForApproval;

impl ToolAuthorizer for ParkForApproval {
    fn authorize(&self, _name: &str, _input: &Value) -> Authorization {
        Authorization::Park
    }
}

struct CountExecutions(Arc<AtomicUsize>);

impl ToolHandler for CountExecutions {
    fn call(&self, input: Value) -> ToolFuture {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(ready(Ok(json!({"echoed": input["text"]}))))
    }
}

fn resume_tools(executions: &Arc<AtomicUsize>) -> Result<TurnTools, FactoryError> {
    Registry::new(vec![Tool {
        name: "echo".to_owned(),
        description: String::new(),
        input_schema: json!({
            "type": "object",
            "properties": {"text": {"type": "string"}},
        }),
        handler: Box::new(CountExecutions(Arc::clone(executions))),
    }])?
    .for_turn(None)
}

fn resume_config() -> ModelConfig {
    ModelConfig {
        model: "claude-test".to_owned(),
        max_tokens: 1024,
        instructions: None,
        api_key: Some("test-key".to_owned()),
    }
}

#[tokio::test]
async fn duplicate_approval_after_resumed_execution_is_not_pending() -> TestResult {
    let executions = Arc::new(AtomicUsize::new(0));
    let tools = resume_tools(&executions)?;
    let provider = ResumeScript::new(vec![
        json!({
            "content": [{"type": "tool_use", "id": "call-1", "name": "echo", "input": {"text": "run once"}}],
            "stop": "tool_use",
        }),
        json!({
            "content": [{"type": "text", "text": "finished"}],
            "stop": "end_turn",
        }),
    ]);
    let config = resume_config();
    let parked = drive_turn(
        &provider,
        &ParkForApproval,
        &Unrestricted,
        &config,
        "go",
        &tools,
    )
    .await
    .map_err(|_| "turn did not park")?;
    let call = parked
        .parked
        .as_ref()
        .ok_or("expected one parked tool call")?;
    if call.id != "call-1" || call.name != "echo" || call.input != json!({"text": "run once"}) {
        return Err(format!("unexpected parked call: {call:?}").into());
    }

    let hub = Arc::new(ApprovalHub::default());
    let decision_rx = spawn_decide_payload(&hub, "call-1", "run-1", "echo", call.input.clone());
    let outcome = async {
        expect_parked(&hub, 1)?;
        let accepted = hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            thread: Some(THREAD),
            run: Some("run-1"),
            ..Response::default()
        })?;
        if accepted != json!({"accepted": true}) {
            return Err(format!("first approval was not accepted: {accepted}").into());
        }
        if recv(&decision_rx)? != ApprovalDecision::Approved {
            return Err("approval gate did not deliver its decision".into());
        }

        let resumed = resume_turn(
            &provider,
            &Unrestricted,
            &Unrestricted,
            &config,
            "go",
            &tools,
            TurnResume {
                transcript: parked.transcript,
                steps: parked.steps,
                step_records: parked.step_records,
                call_id: "call-1".to_owned(),
                decision: Authorization::Allow,
            },
        )
        .await
        .map_err(|_| "approved parked call did not resume")?;
        if resumed.text != "finished" || executions.load(Ordering::SeqCst) != 1 {
            return Err(format!(
                "resume result {:?}, executions {}",
                resumed.text,
                executions.load(Ordering::SeqCst)
            )
            .into());
        }

        let duplicate = hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            thread: Some(THREAD),
            run: Some("run-1"),
            ..Response::default()
        })?;
        if duplicate != json!({"accepted": false, "reason": "not_pending"}) {
            return Err(format!("duplicate approval after execution: {duplicate}").into());
        }
        if executions.load(Ordering::SeqCst) != 1 {
            return Err("duplicate approval caused another tool execution".into());
        }
        Ok(())
    }
    .await;
    hub.close()?;
    outcome
}

const WAIT: Duration = Duration::from_secs(5);

fn expect_parked(hub: &ApprovalHub, count: usize) -> TestResult {
    let start = std::time::Instant::now();
    match hub.wait_for_parked_within(count, WAIT)? {
        ParkWait::Parked if start.elapsed() < WAIT / 2 => Ok(()),
        ParkWait::Parked => Err(format!("{count} gates parked only at the deadline").into()),
        other => Err(format!("expected {count} parked gates, got {other:?}").into()),
    }
}

fn expect_suspended(hub: &ApprovalHub, call: &str, run: &str) -> TestResult {
    if hub.wait_for_suspension_within(call, THREAD, run, WAIT)? {
        Ok(())
    } else {
        Err(format!("suspension {call}/{run} never parked").into())
    }
}

fn with_hub<T>(
    hub: &ApprovalHub,
    body: impl FnOnce() -> Result<T, Box<dyn Error>>,
) -> Result<T, Box<dyn Error>> {
    let outcome = body();
    hub.close()?;
    outcome
}

fn decide_async(
    gate: &mut ParkingApprovalGate,
    call: &str,
    tool: &str,
    args: &Value,
) -> Result<ApprovalDecision, FactoryError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| FactoryError::new(error.to_string()))?
        .block_on(gate.decide(call, tool, args))
}

fn spawn_decide(
    hub: &Arc<ApprovalHub>,
    call: &'static str,
    run: &'static str,
) -> mpsc::Receiver<Result<ApprovalDecision, FactoryError>> {
    spawn_decide_on(hub, THREAD, call, run)
}

fn spawn_decide_on(
    hub: &Arc<ApprovalHub>,
    thread: &'static str,
    call: &'static str,
    run: &'static str,
) -> mpsc::Receiver<Result<ApprovalDecision, FactoryError>> {
    let (tx, rx) = mpsc::channel();
    let hub = Arc::clone(hub);
    std::thread::spawn(move || {
        let mut gate = ParkingApprovalGate::new(hub, thread, run);
        let _ = tx.send(decide_async(
            &mut gate,
            call,
            "ask_user",
            &json!({ "question": "ok?" }),
        ));
    });
    rx
}

fn spawn_decide_payload(
    hub: &Arc<ApprovalHub>,
    call: &'static str,
    run: &'static str,
    tool: &'static str,
    args: Value,
) -> mpsc::Receiver<Result<ApprovalDecision, FactoryError>> {
    let (tx, rx) = mpsc::channel();
    let hub = Arc::clone(hub);
    std::thread::spawn(move || {
        let mut gate = ParkingApprovalGate::new(hub, THREAD, run);
        let _ = tx.send(decide_async(&mut gate, call, tool, &args));
    });
    rx
}

fn spawn_await(
    hub: &Arc<ApprovalHub>,
    call: &'static str,
    run: &'static str,
) -> mpsc::Receiver<Result<Resume, FactoryError>> {
    let (tx, rx) = mpsc::channel();
    let hub = Arc::clone(hub);
    std::thread::spawn(move || {
        let _ = tx.send(hub.await_resume(call, THREAD, run));
    });
    rx
}

fn recv<T>(rx: &mpsc::Receiver<Result<T, FactoryError>>) -> Result<T, Box<dyn Error>> {
    Ok(rx.recv_timeout(WAIT)??)
}

fn decide_through(response: Response<'_>) -> Result<ApprovalDecision, Box<dyn Error>> {
    let hub = Arc::new(ApprovalHub::default());
    let rx = spawn_decide(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_parked(&hub, 1)?;
        hub.respond_to_approval(response)?;
        recv(&rx)
    })
}

#[test]
fn decline_with_id_blocks_turn_then_denies() -> TestResult {
    let decision = decide_through(Response {
        decision: Some("decline"),
        call: Some("call-1"),
        ..Response::default()
    })?;
    if decision != declined() {
        return Err(format!("decline delivered {decision:?}").into());
    }
    Ok(())
}

#[test]
fn decline_reason_from_context_is_carried_to_turn() -> TestResult {
    let decision = decide_through(Response {
        decision: Some("decline"),
        call: Some("call-1"),
        decline_reason: Some("  not now  "),
        ..Response::default()
    })?;
    if decision
        != (ApprovalDecision::Denied {
            reason: "  not now  ".to_owned(),
        })
    {
        return Err(format!("decline reason delivered {decision:?}").into());
    }
    Ok(())
}

#[test]
fn blank_decline_reason_falls_back_to_canonical_text() -> TestResult {
    let decision = decide_through(Response {
        decision: Some("decline"),
        call: Some("call-1"),
        decline_reason: Some("   "),
        ..Response::default()
    })?;
    if decision != declined() {
        return Err(format!("blank reason delivered {decision:?}").into());
    }
    Ok(())
}

#[test]
fn approve_without_id_resumes_sole_parked_turn() -> TestResult {
    let decision = decide_through(Response {
        decision: Some("approve"),
        ..Response::default()
    })?;
    if decision != ApprovalDecision::Approved {
        return Err(format!("approve delivered {decision:?}").into());
    }
    Ok(())
}

#[test]
fn absent_id_with_two_parked_turns_is_stale_until_id_given() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let rx_one = spawn_decide(&hub, "call-1", "run-1");
    let rx_two = spawn_decide(&hub, "call-2", "run-1");
    with_hub(&hub, || {
        expect_parked(&hub, 2)?;
        let rejected = hub.respond_to_approval(Response {
            decision: Some("approve"),
            ..Response::default()
        })?;
        if rejected != json!({ "accepted": false, "reason": "stale_tool_call" }) {
            return Err(format!("ambiguous response was {rejected}").into());
        }
        hub.respond_to_approval(Response {
            decision: Some("decline"),
            call: Some("call-2"),
            ..Response::default()
        })?;
        if recv(&rx_two)? != declined() {
            return Err("call-2 did not receive its decline".into());
        }
        hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })?;
        if recv(&rx_one)? != ApprovalDecision::Approved {
            return Err("call-1 did not receive its approval".into());
        }
        Ok(())
    })
}

#[test]
fn delivered_resume_is_removed_from_pending_suspensions() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let rx = spawn_await(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_suspended(&hub, "call-1", "run-1")?;
        hub.respond_to_suspension(
            json!({ "ok": 1 }),
            Some("call-1"),
            Some(THREAD),
            Some("run-1"),
        )?;
        recv(&rx)?;
        if hub
            .respond_to_suspension(json!({}), Some("call-1"), Some(THREAD), Some("run-1"))?
            .is_some()
        {
            return Err("resume was delivered twice".into());
        }
        Ok(())
    })
}

#[test]
fn resume_is_keyed_by_exact_run() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let rx = spawn_await(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_suspended(&hub, "call-1", "run-1")?;
        if hub
            .respond_to_suspension(json!({}), Some("call-1"), Some(THREAD), Some("run-2"))?
            .is_some()
        {
            return Err("resume for run-2 reached run-1 suspension".into());
        }
        hub.respond_to_suspension(json!({}), Some("call-1"), Some(THREAD), Some("run-1"))?;
        recv(&rx)?;
        Ok(())
    })
}

#[test]
fn suspension_blocks_until_resume_delivers_data() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let data = json!({ "action": "approved", "note": "go ahead" });
    let rx = spawn_await(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_suspended(&hub, "call-1", "run-1")?;
        hub.respond_to_suspension(data.clone(), Some("call-1"), Some(THREAD), Some("run-1"))?;
        let resume = recv(&rx)?;
        if resume.data != data || resume.call != "call-1" || resume.run != "run-1" {
            return Err(format!("resume delivered {resume:?}").into());
        }
        Ok(())
    })
}

#[test]
fn closed_hub_releases_parked_turn_with_error() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let rx = spawn_decide(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_parked(&hub, 1)?;
        Ok(())
    })?;
    match rx.recv_timeout(WAIT) {
        Ok(Err(_)) => Ok(()),
        Ok(Ok(decision)) => Err(format!("a closed hub decided {decision:?}").into()),
        Err(e) => Err(format!("a closed hub never released the turn: {e}").into()),
    }
}

#[test]
fn arm_stores_tool_name_and_args() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    let args = json!({ "question": "ok?", "choices": ["yes", "no"] });
    registry.arm("call-7", "ask_user", "thread-a", "run-9", &args);
    let want = vec![(
        "call-7".to_owned(),
        "ask_user".to_owned(),
        Some("thread-a".to_owned()),
        Some("run-9".to_owned()),
        args,
    )];
    if registry.parked() != want {
        return Err(format!("parked {:?}", registry.parked()).into());
    }
    Ok(())
}

#[test]
fn rearm_cannot_retarget_an_outstanding_prompt() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    let first = json!({ "question": "first?" });
    let second = json!({ "question": "second?" });
    registry.arm("call-1", TOOL, THREAD, "run-1", &first);
    registry.arm("call-1", TOOL, THREAD, "run-1", &second);
    if registry.gate_count() != 1 {
        return Err(format!("re-arm produced {} gates", registry.gate_count()).into());
    }
    let parked = registry.parked();
    let want = vec![(
        "call-1".to_owned(),
        TOOL.to_owned(),
        Some(THREAD.to_owned()),
        Some("run-1".to_owned()),
        first,
    )];
    if parked != want {
        return Err(format!("pending gate changed before approval: {parked:?}").into());
    }
    registry.respond(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        ..Response::default()
    });
    registry.arm("call-1", TOOL, THREAD, "run-1", &second);
    if registry.decision_for("call-1", THREAD, "run-1").is_some() {
        return Err("the re-armed call inherited the prior approval".into());
    }
    Ok(())
}

#[test]
fn rearm_with_changed_tool_forces_fresh_approval() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "write", THREAD, "run-1", &json!({}));
    registry.respond(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        ..Response::default()
    });
    registry.arm("call-1", "exec", THREAD, "run-1", &json!({}));
    if registry.decision_for("call-1", THREAD, "run-1").is_some() {
        return Err("a tool change inherited the write approval".into());
    }
    let parked = registry.parked();
    if parked[0].1 != "exec" {
        return Err(format!("parked kept the stale tool: {parked:?}").into());
    }
    Ok(())
}

#[test]
fn exact_rearm_deduplicates_and_keeps_queued_decision() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    let args = json!({ "question": "ok?" });
    registry.arm("call-1", "ask_user", THREAD, "run-1", &args);
    registry.arm("call-1", "ask_user", THREAD, "run-1", &args);
    if registry.gate_count() != 1 {
        return Err(format!("exact re-arm produced {} gates", registry.gate_count()).into());
    }
    registry.respond(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        ..Response::default()
    });
    if registry.decision_for("call-1", THREAD, "run-1") != Some(&ApprovalDecision::Approved) {
        return Err("the exact retry lost its approval".into());
    }
    Ok(())
}

#[test]
fn exact_rearm_reclaims_queued_approval_without_reprompt() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let args = json!({ "question": "ok?" });
    hub.with_state(|state| {
        state.arm("call-1", "ask_user", THREAD, "run-1", &args);
        state.respond(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })
    })?;
    // A reconnect re-arming the identical payload must reclaim the queued
    // approval immediately, leaving nothing pending.
    let rx = spawn_decide_payload(&hub, "call-1", "run-1", "ask_user", args);
    with_hub(&hub, || {
        if recv(&rx)? != ApprovalDecision::Approved {
            return Err("the exact retry did not reclaim the queued approval".into());
        }
        if hub.with_state(|state| state.gate_count())? != 0 {
            return Err("a reclaimed decision left the gate pending".into());
        }
        Ok(())
    })
}

#[test]
fn redecide_with_changed_args_parks_again_instead_of_inheriting() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let stale = json!({ "question": "stale?" });
    let fresh = json!({ "question": "fresh?" });
    hub.with_state(|state| {
        state.arm("call-1", "ask_user", THREAD, "run-1", &stale);
        state.respond(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })
    })?;
    let rx = spawn_decide_payload(&hub, "call-1", "run-1", "ask_user", fresh);
    with_hub(&hub, || {
        expect_parked(&hub, 1)?;
        if rx.recv_timeout(Duration::from_millis(100)).is_ok() {
            return Err("the re-armed call inherited the stale approval".into());
        }
        hub.respond_to_approval(Response {
            decision: Some("decline"),
            call: Some("call-1"),
            ..Response::default()
        })?;
        if recv(&rx)? != declined() {
            return Err("the fresh decline did not reach the re-armed call".into());
        }
        Ok(())
    })
}

#[test]
fn unsupported_approval_decisions_are_rejected_without_consuming_the_gate() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", TOOL, THREAD, "run-1", &json!({}));

    for decision in [None, Some("allow"), Some("unknown")] {
        let response = registry.respond(Response {
            decision,
            call: Some("call-1"),
            ..Response::default()
        });
        if response != json!({ "accepted": false, "reason": "invalid_decision" }) {
            return Err(format!("unsupported decision {decision:?} returned {response}").into());
        }
        if registry.gate_count() != 1 {
            return Err(format!("unsupported decision {decision:?} consumed the gate").into());
        }
    }
    if !registry.always_allowed().is_empty() {
        return Err("unsupported decision recorded an always-allow".into());
    }
    Ok(())
}

#[test]
fn is_scope_does_not_match_an_untagged_owner() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm_tagged("call-1", TOOL, None, None, &json!({}));
    let scope = GateScope {
        thread: Field::Is(THREAD),
        ..GateScope::default()
    };
    if registry.is_armed_in(&scope) {
        return Err("an exact thread scope matched an untagged gate".into());
    }
    Ok(())
}

#[test]
fn suspension_operations_require_matching_thread() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", "thread-a", "run-1");
    let rejected = registry.claim_suspension(Some("call-1"), None, Some("run-1"));
    if rejected["accepted"] != json!(false) {
        return Err(format!("threadless claim was accepted: {rejected}").into());
    }
    let rejected = registry.claim_suspension(Some("call-1"), Some("thread-b"), Some("run-1"));
    if rejected["accepted"] != json!(false) {
        return Err(format!("wrong-thread claim was accepted: {rejected}").into());
    }
    if registry
        .respond_to_suspension(json!({}), Some("call-1"), Some("thread-b"), Some("run-1"))
        .is_some()
    {
        return Err("wrong-thread response resumed the suspension".into());
    }
    if !registry.has_pending_suspension(Some("call-1"), Some("thread-a"), Some("run-1")) {
        return Err("wrong-thread operations consumed the suspension".into());
    }
    if registry
        .suspension_tool_name(Some("call-1"), None, Some("run-1"))
        .is_some()
        || registry
            .suspension_tool_name(Some("call-1"), Some("thread-b"), Some("run-1"))
            .is_some()
    {
        return Err("threadless or wrong-thread lookup exposed the suspension".into());
    }
    Ok(())
}

#[test]
fn absent_tool_call_id_matches_any_call() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", TOOL, THREAD, "run-1", &json!({}));
    let reply = registry.respond(Response {
        decision: Some("approve"),
        thread: Some(THREAD),
        run: Some("run-1"),
        ..Response::default()
    });
    if reply != json!({ "accepted": true }) {
        return Err(format!("absent call id rejected: {reply}").into());
    }
    Ok(())
}

#[test]
fn always_allow_is_recorded_only_for_that_decision_as_tool_then_thread() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", "bash", "thread-a", "run-1", &json!({}));
    registry.respond(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        ..Response::default()
    });
    if !registry.always_allowed().is_empty() {
        return Err("a plain approve recorded an always-allow".into());
    }
    registry.arm("call-2", "bash", "thread-a", "run-1", &json!({}));
    registry.respond(Response {
        decision: Some("always_allow_category"),
        call: Some("call-2"),
        ..Response::default()
    });
    let want = vec![("bash".to_owned(), Some("thread-a".to_owned()))];
    if registry.always_allowed() != want.as_slice() {
        return Err(format!("always-allow recorded {:?}", registry.always_allowed()).into());
    }
    Ok(())
}

#[test]
fn decision_for_same_call_id_distinguishes_thread_and_run() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", TOOL, "thread-a", "run-1", &json!({}));
    registry.arm("call-1", TOOL, "thread-a", "run-2", &json!({}));
    registry.respond(Response {
        decision: Some("decline"),
        call: Some("call-1"),
        thread: Some("thread-a"),
        run: Some("run-1"),
        decline_reason: None,
    });
    registry.respond(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        thread: Some("thread-a"),
        run: Some("run-2"),
        decline_reason: None,
    });
    if registry.decision_for("call-1", "thread-a", "run-1") != Some(&declined()) {
        return Err("run-1 did not keep its decline".into());
    }
    if registry.decision_for("call-1", "thread-a", "run-2") != Some(&ApprovalDecision::Approved) {
        return Err("run-2 did not keep its approval".into());
    }
    if registry
        .decision_for("call-1", "thread-b", "run-1")
        .is_some()
    {
        return Err("a different thread found a decision".into());
    }
    Ok(())
}

#[test]
fn response_before_park_is_rejected_and_decide_then_parks() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let rejected = hub.respond_to_approval(Response {
        decision: Some("approve"),
        ..Response::default()
    })?;
    if rejected != json!({ "accepted": false, "reason": "not_pending" }) {
        return Err(format!("pre-park response was {rejected}").into());
    }
    let rx = spawn_decide(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_parked(&hub, 1)?;
        let parked = hub.with_state(|state| state.parked())?;
        let want = vec![(
            "call-1".to_owned(),
            "ask_user".to_owned(),
            Some(THREAD.to_owned()),
            Some("run-1".to_owned()),
            json!({ "question": "ok?" }),
        )];
        if parked != want {
            return Err(format!("parked rows {parked:?}").into());
        }
        hub.respond_to_approval(Response {
            decision: Some("approve"),
            ..Response::default()
        })?;
        if recv(&rx)? != ApprovalDecision::Approved {
            return Err("the pre-park response leaked into the decision".into());
        }
        Ok(())
    })
}

#[test]
fn pending_error_text_is_not_pending_when_empty_else_stale() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    let empty = registry.respond(Response {
        decision: Some("approve"),
        ..Response::default()
    });
    if empty != json!({ "accepted": false, "reason": "not_pending" }) {
        return Err(format!("empty registry replied {empty}").into());
    }
    registry.arm("call-1", TOOL, THREAD, "run-1", &json!({}));
    let mismatch = registry.respond(Response {
        decision: Some("approve"),
        call: Some("call-9"),
        ..Response::default()
    });
    if mismatch != json!({ "accepted": false, "reason": "stale_tool_call" }) {
        return Err(format!("mismatched call replied {mismatch}").into());
    }
    Ok(())
}

#[test]
fn register_suspension_is_deduplicated() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", THREAD, "run-1");
    registry.register_suspension("call-1", THREAD, "run-1");
    let claim = registry.claim_suspension(Some("call-1"), Some(THREAD), Some("run-1"));
    if claim["accepted"] != json!(true) {
        return Err(format!("a duplicated suspension was not claimable: {claim}").into());
    }
    Ok(())
}

#[test]
fn has_suspension_matches_exact_run_id() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", THREAD, "run-1");
    if registry.has_suspension("call-1", THREAD, "run-2") {
        return Err("run-2 found run-1's suspension".into());
    }
    if !registry.has_suspension("call-1", THREAD, "run-1") {
        return Err("run-1 did not find its suspension".into());
    }
    Ok(())
}

fn declined_for(thread: &str, run: &str) -> ApprovalRegistry {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", TOOL, thread, run, &json!({}));
    registry.respond(Response {
        decision: Some("decline"),
        call: Some("call-1"),
        thread: Some(thread),
        run: Some(run),
        decline_reason: None,
    });
    registry
}

#[test]
fn decision_is_keyed_by_exact_thread_and_run() -> TestResult {
    let registry = declined_for("thread-a", "run-b");
    if registry
        .decision_for("call-1", "run-b", "thread-a")
        .is_some()
    {
        return Err("a swapped thread and run found the decision".into());
    }
    if registry.decision_for("call-1", "thread-a", "run-b") != Some(&declined()) {
        return Err("the exact thread and run did not find the decision".into());
    }
    Ok(())
}

#[test]
fn has_suspension_matches_exact_call_and_thread() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.register_suspension("call-1", THREAD, "run-1");
    if registry.has_suspension("call-2", THREAD, "run-1") {
        return Err("call-2 found call-1's suspension".into());
    }
    if registry.has_suspension("call-1", "thread-x", "run-1") {
        return Err("another thread found the suspension".into());
    }
    Ok(())
}

#[test]
fn closed_hub_wakes_suspension_waiter() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let (started_tx, started_rx) = mpsc::channel();
    let suspension_waiter = {
        let hub = Arc::clone(&hub);
        let started_tx = started_tx.clone();
        std::thread::spawn(move || {
            let _ = started_tx.send(());
            let start = std::time::Instant::now();
            let result = hub.wait_for_suspension_within("call-1", THREAD, "run-1", WAIT);
            (result, start.elapsed())
        })
    };
    let parked_waiter = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            let _ = started_tx.send(());
            let start = std::time::Instant::now();
            let result = hub.wait_for_parked_within(1, WAIT);
            (result, start.elapsed())
        })
    };
    started_rx.recv_timeout(WAIT)?;
    started_rx.recv_timeout(WAIT)?;
    std::thread::sleep(Duration::from_millis(50));
    hub.close()?;
    let (suspension_result, suspension_elapsed) = suspension_waiter
        .join()
        .map_err(|_| "suspension waiter panicked")?;
    if suspension_result? {
        return Err("closed empty hub reported a suspension".into());
    }
    let (parked_result, parked_elapsed) =
        parked_waiter.join().map_err(|_| "parked waiter panicked")?;
    if parked_result? != ParkWait::Closed {
        return Err("closed hub did not report closure to parked waiter".into());
    }
    if suspension_elapsed >= WAIT / 2 || parked_elapsed >= WAIT / 2 {
        return Err("closed hub did not promptly release waiters".into());
    }
    Ok(())
}

#[test]
fn closed_hub_releases_awaiting_turn() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let rx = spawn_await(&hub, "call-1", "run-1");
    with_hub(&hub, || expect_suspended(&hub, "call-1", "run-1"))?;
    match rx.recv_timeout(WAIT) {
        Ok(Err(_)) => Ok(()),
        Ok(Ok(resume)) => Err(format!("a closed hub resumed {resume:?}").into()),
        Err(e) => Err(format!("a closed hub never released the awaiting turn: {e}").into()),
    }
}

#[test]
fn scoped_cancellation_releases_only_the_matching_approval_gate() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let cancelled = spawn_decide_on(&hub, "thread-a", "call-a", "run-a");
    let retained = spawn_decide_on(&hub, "thread-b", "call-b", "run-b");
    if !matches!(hub.wait_for_parked_within(2, WAIT)?, ParkWait::Parked) {
        return Err("both approval gates did not park".into());
    }
    hub.cancel(&GateScope {
        thread: Field::Is("thread-a"),
        run: Field::Is("run-a"),
        ..GateScope::default()
    })?;
    match cancelled.recv_timeout(WAIT) {
        Ok(Ok(ApprovalDecision::Denied { .. })) => {}
        Ok(result) => return Err(format!("scoped cancellation returned {result:?}").into()),
        Err(error) => {
            return Err(format!("scoped cancellation did not release its gate: {error}").into());
        }
    }
    if retained.recv_timeout(Duration::from_millis(100)).is_ok() {
        return Err("scoped cancellation released a different run's gate".into());
    }
    hub.respond_to_approval(Response {
        decision: Some("approve"),
        call: Some("call-b"),
        thread: Some("thread-b"),
        run: Some("run-b"),
        decline_reason: None,
    })?;
    if recv(&retained)? != ApprovalDecision::Approved {
        return Err("the unrelated approval did not remain usable".into());
    }
    Ok(())
}

#[test]
fn parked_waiter_wakes_when_gate_arms() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let waiter = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let parked = hub.wait_for_parked_within(1, WAIT);
            (parked, start.elapsed())
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let _gate = spawn_decide(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        let (parked, elapsed) = waiter.join().map_err(|_| "waiter panicked")?;
        if !matches!(parked?, ParkWait::Parked) {
            return Err("waiter did not see the armed gate".into());
        }
        if elapsed >= WAIT / 2 {
            return Err(format!("waiter slept {elapsed:?} before waking").into());
        }
        Ok(())
    })
}

#[test]
fn suspension_waiter_wakes_when_turn_suspends() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let waiter = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let suspended = hub.wait_for_suspension_within("call-1", THREAD, "run-1", WAIT);
            (suspended, start.elapsed())
        })
    };
    std::thread::sleep(Duration::from_millis(100));
    let rx = spawn_await(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        let (suspended, elapsed) = waiter.join().map_err(|_| "waiter panicked")?;
        if !suspended? {
            return Err("the suspension never woke its waiter".into());
        }
        if elapsed >= WAIT / 2 {
            return Err(format!("waiter slept {elapsed:?} before waking").into());
        }
        hub.respond_to_suspension(json!({}), Some("call-1"), Some(THREAD), Some("run-1"))?;
        recv(&rx)?;
        Ok(())
    })
}

#[test]
fn gate_does_not_take_decision_delivered_to_other_thread() -> TestResult {
    const ROUNDS: usize = 50;
    for _ in 0..ROUNDS {
        let hub = Arc::new(ApprovalHub::default());
        let rx_a = spawn_decide_on(&hub, "thread-a", "call-1", "run-1");
        let rx_b = spawn_decide_on(&hub, "thread-b", "call-1", "run-1");
        with_hub(&hub, || {
            expect_parked(&hub, 2)?;
            hub.respond_to_approval(Response {
                decision: Some("approve"),
                call: Some("call-1"),
                thread: Some("thread-a"),
                run: Some("run-1"),
                decline_reason: None,
            })?;
            if recv(&rx_a)? != ApprovalDecision::Approved {
                return Err("thread-a did not get its approval".into());
            }
            if rx_b.recv_timeout(Duration::from_millis(5)).is_ok() {
                return Err("thread-b took thread-a's decision".into());
            }
            hub.respond_to_approval(Response {
                decision: Some("approve"),
                call: Some("call-1"),
                thread: Some("thread-b"),
                run: Some("run-1"),
                decline_reason: None,
            })?;
            if recv(&rx_b)? != ApprovalDecision::Approved {
                return Err("thread-b did not get its own approval".into());
            }
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn awaiting_turn_ignores_resume_for_other_run() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    hub.with_state(|state| state.register_suspension("call-1", THREAD, "run-1"))?;
    hub.respond_to_suspension(
        json!({ "for": "run-1" }),
        Some("call-1"),
        Some(THREAD),
        Some("run-1"),
    )?;
    let rx = spawn_await(&hub, "call-1", "run-2");
    with_hub(&hub, || {
        expect_suspended(&hub, "call-1", "run-2")?;
        hub.respond_to_suspension(
            json!({ "for": "run-2" }),
            Some("call-1"),
            Some(THREAD),
            Some("run-2"),
        )?;
        let resume = recv(&rx)?;
        if resume.run != "run-2" || resume.data != json!({ "for": "run-2" }) {
            return Err(format!("run-2 received {resume:?}").into());
        }
        Ok(())
    })
}

#[test]
fn delivered_resume_is_consumed_by_one_await() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let first = spawn_await(&hub, "call-1", "run-1");
    with_hub(&hub, || {
        expect_suspended(&hub, "call-1", "run-1")?;
        hub.respond_to_suspension(
            json!({ "n": 1 }),
            Some("call-1"),
            Some(THREAD),
            Some("run-1"),
        )?;
        recv(&first)?;
        let second = spawn_await(&hub, "call-1", "run-1");
        if second.recv_timeout(Duration::from_millis(200)).is_ok() {
            return Err("a consumed resume answered a second await".into());
        }
        hub.respond_to_suspension(
            json!({ "n": 2 }),
            Some("call-1"),
            Some(THREAD),
            Some("run-1"),
        )?;
        let resume = recv(&second)?;
        if resume.data != json!({ "n": 2 }) {
            return Err(format!("second await received {resume:?}").into());
        }
        Ok(())
    })
}

#[test]
fn wait_for_parked_times_out_on_empty_hub() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let (tx, rx) = mpsc::channel();
    let waiter = Arc::clone(&hub);
    std::thread::spawn(move || {
        let _ = tx.send(waiter.wait_for_parked_within(1, Duration::from_millis(50)));
    });
    let outcome = recv(&rx)?;
    if matches!(outcome, ParkWait::TimedOut) {
        Ok(())
    } else {
        Err(format!("empty hub waited to {outcome:?}").into())
    }
}

#[test]
fn cancel_declines_only_gates_matching_the_filter() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("c1", TOOL, "t1", "r1", &Value::Null);
    registry.arm("c2", TOOL, "t2", "r2", &Value::Null);
    let released = registry.cancel(&GateScope {
        call: None,
        thread: Field::Is("t1"),
        run: Field::Is("r1"),
    });
    assert_eq!(released, vec!["c1".to_owned()]);
    assert_eq!(registry.gate_count(), 1);
    assert_eq!(
        registry.decision_for("c1", "t1", "r1"),
        Some(&declined()),
        "a cancelled gate declines with the default reason"
    );
    assert!(registry.decision_for("c2", "t2", "r2").is_none());
    Ok(())
}

#[test]
fn cancel_without_filter_releases_every_gate() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("c1", TOOL, "t1", "r1", &Value::Null);
    registry.arm("c2", TOOL, "t2", "r2", &Value::Null);
    let released = registry.cancel(&GateScope::default());
    assert_eq!(released, vec!["c1".to_owned(), "c2".to_owned()]);
    assert_eq!(registry.gate_count(), 0);
    assert_eq!(registry.decision_for("c2", "t2", "r2"), Some(&declined()));
    Ok(())
}

#[test]
fn detach_releases_gate_without_a_decision() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("c1", TOOL, "t1", "r1", &Value::Null);
    let released = registry.detach(&GateScope {
        thread: Field::Is("t1"),
        ..GateScope::default()
    });
    assert_eq!(released, vec!["c1".to_owned()]);
    assert_eq!(registry.gate_count(), 0);
    assert_eq!(
        registry.decision_for("c1", "t1", "r1"),
        Some(&ApprovalDecision::Detached),
        "a detached gate resolves as detached, not declined"
    );
    Ok(())
}

#[test]
fn detach_scoped_to_thread_leaves_other_threads_parked() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("c1", TOOL, "t1", "r1", &Value::Null);
    registry.arm("c2", TOOL, "t2", "r2", &Value::Null);
    let released = registry.detach(&GateScope {
        thread: Field::Is("t1"),
        ..GateScope::default()
    });
    assert_eq!(released, vec!["c1".to_owned()]);
    assert_eq!(registry.gate_count(), 1);
    assert_eq!(registry.decision_for("c2", "t2", "r2"), None);
    Ok(())
}

#[test]
fn response_after_close_is_not_pending_and_never_reaches_a_turn() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    hub.close()?;
    let answer = hub.respond_to_approval(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        ..Response::default()
    })?;
    if answer != json!({ "accepted": false, "reason": "not_pending" }) {
        return Err(format!("late response answered {answer}").into());
    }
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), THREAD, "run-1");
    if decide_async(&mut gate, "call-1", TOOL, &json!({})).is_ok() {
        return Err("a closed hub let a turn decide".into());
    }
    if hub.with_state(|state| state.gate_count())? != 0 {
        return Err("a closed hub parked a gate".into());
    }
    Ok(())
}

#[test]
fn decision_queued_before_close_is_not_consumed_after_close() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    hub.with_state(|state| {
        state.arm("call-1", TOOL, THREAD, "run-1", &json!({}));
        state.respond(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })
    })?;
    hub.close()?;
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), THREAD, "run-1");
    match decide_async(&mut gate, "call-1", TOOL, &json!({})) {
        Ok(decision) => Err(format!("a cancelled turn consumed {decision:?}").into()),
        Err(_) => Ok(()),
    }
}

#[test]
fn suspension_resume_after_close_is_rejected() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    hub.with_state(|state| state.register_suspension("call-1", THREAD, "run-1"))?;
    hub.close()?;
    if hub
        .respond_to_suspension(
            json!({ "x": 1 }),
            Some("call-1"),
            Some(THREAD),
            Some("run-1"),
        )?
        .is_some()
    {
        return Err("a closed hub delivered a resume".into());
    }
    if hub.await_resume("call-1", THREAD, "run-1").is_ok() {
        return Err("a closed hub let a turn await a resume".into());
    }
    Ok(())
}

#[tokio::test]
async fn dropping_an_awaiting_gate_discards_its_pending_approval() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut gate = ParkingApprovalGate::with_cancel(Arc::clone(&hub), THREAD, "run-1", cancel);
    let args = json!({ "question": "ok?" });
    let mut future = Box::pin(gate.decide("call-1", "ask_user", &args));
    let waker = futures::task::noop_waker();
    let mut context = std::task::Context::from_waker(&waker);
    assert!(matches!(
        Future::poll(future.as_mut(), &mut context),
        std::task::Poll::Pending
    ));
    assert_eq!(hub.with_state(|state| state.gate_count())?, 1);
    drop(future);
    assert_eq!(hub.with_state(|state| state.gate_count())?, 0);
    assert_eq!(
        hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })?,
        json!({ "accepted": false, "reason": "not_pending" })
    );
    Ok(())
}

#[tokio::test]
async fn cancellation_takes_precedence_over_a_queued_approval() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    hub.with_state(|state| {
        state.arm(
            "call-1",
            "ask_user",
            THREAD,
            "run-1",
            &json!({ "question": "ok?" }),
        );
        state.respond(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })
    })?;
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut gate = ParkingApprovalGate::with_cancel(Arc::clone(&hub), THREAD, "run-1", cancel);
    let args = json!({ "question": "ok?" });

    match gate.decide("call-1", "ask_user", &args).await {
        Err(error) if error.to_string() == "controller turn cancelled" => {}
        other => return Err(format!("expected cancellation, got {other:?}").into()),
    }
    let decision_remains =
        hub.with_state(|state| state.decision_for("call-1", THREAD, "run-1").is_some())?;
    assert!(
        !decision_remains,
        "cancellation must discard an already queued decision"
    );
    Ok(())
}

#[tokio::test]
async fn cancellation_discards_a_parked_approval() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut gate =
        ParkingApprovalGate::with_cancel(Arc::clone(&hub), THREAD, "run-1", Arc::clone(&cancel));
    let args = json!({ "question": "ok?" });
    let deciding = gate.decide("call-1", "ask_user", &args);
    tokio::pin!(deciding);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    loop {
        if hub.with_state(|state| state.gate_count())? == 1 {
            break;
        }
        tokio::select! {
            outcome = deciding.as_mut() => return Err(format!("decision ended before cancellation: {outcome:?}").into()),
            _ = tokio::time::sleep_until(deadline) => return Err("approval gate did not park".into()),
            _ = tokio::task::yield_now() => {}
        }
    }

    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let result = tokio::time::timeout(Duration::from_secs(1), deciding.as_mut()).await?;
    match result {
        Err(error) if error.to_string() == "controller turn cancelled" => {}
        other => return Err(format!("cancellation returned {other:?}").into()),
    }
    assert_eq!(hub.with_state(|state| state.gate_count())?, 0);
    assert_eq!(
        hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })?,
        json!({ "accepted": false, "reason": "not_pending" })
    );
    Ok(())
}

#[test]
fn response_after_close_is_rejected_even_with_a_gate_parked() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    hub.with_state(|state| state.arm("call-1", TOOL, THREAD, "run-1", &json!({})))?;
    hub.close()?;
    let answer = hub.respond_to_approval(Response {
        decision: Some("approve"),
        call: Some("call-1"),
        ..Response::default()
    })?;
    if answer != json!({ "accepted": false, "reason": "not_pending" }) {
        return Err(format!("late response answered {answer}").into());
    }
    if hub.with_state(|state| state.decision_for("call-1", THREAD, "run-1").is_some())? {
        return Err("a late response queued a decision".into());
    }
    Ok(())
}
