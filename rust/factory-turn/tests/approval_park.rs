//! Replays `fixtures/approval_controller.json`, captured from the installed
//! `@mastra/core` AgentController by `tests/capture/approval_capture.mjs`, against
//! the port's approval registry. Each scenario's operations run in order; the
//! returned values, parked rows, claim results, resume deliveries, and gate
//! decisions must equal what the JS controller returned.
//!
//! The parking tests drive a real second thread: the turn blocks in
//! `ParkingApprovalGate::decide` or `ApprovalHub::await_resume` while the test
//! waits on the hub's condvar until the wait is parked, then responds.

use std::error::Error;
use std::sync::Arc;

use factory_turn::approval_park::{
    ApprovalHub, ApprovalRegistry, ParkingApprovalGate, Response, Resume,
};
use factory_turn::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/approval_controller.json");
/// Number of scenarios the capture driver emits. A change here means the
/// fixture was recaptured and the port's coverage must be re-read.
const SCENARIO_COUNT: usize = 24;
const THREAD: &str = "<thread>";
const TOOL: &str = "echo";
const DECLINED: &str = "Tool call was not approved by the user";

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// The UI response a captured `respond` or `ctrlRespond` op carried. An absent
/// key is `None`, which the JS controller treats as no constraint.
fn response_from(args: &Value) -> Response<'_> {
    Response {
        decision: str_arg(args, "decision"),
        call: str_arg(args, "toolCallId"),
        thread: str_arg(args, "threadId"),
        run: str_arg(args, "runId"),
        decline_reason: None,
    }
}

fn scenarios() -> Result<Vec<Value>, Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let scenarios = fixture["scenarios"]
        .as_array()
        .ok_or("scenarios is not an array")?
        .clone();
    if scenarios.len() != SCENARIO_COUNT {
        return Err(format!(
            "expected {SCENARIO_COUNT} scenarios, fixture has {}",
            scenarios.len()
        )
        .into());
    }
    Ok(scenarios)
}

/// Runs one captured operation against the registry and returns the value the
/// port produced in the same shape the capture recorded it.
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
            str_arg(args, "runId"),
        )),
        "resume" => {
            registry.respond_to_suspension(
                args["resumeData"].clone(),
                str_arg(args, "toolCallId"),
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

/// The gate decision label the capture recorded for an armed slot.
fn decision_label(decision: Option<&ApprovalDecision>) -> &'static str {
    match decision {
        Some(ApprovalDecision::Approved) => "approve",
        Some(ApprovalDecision::Denied { .. }) => "decline",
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

/// The suspensions a scenario registers, read back from its `ask_user` claims
/// and resume targets. The capture registers each named pair before its ops.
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

#[test]
fn captured_scenarios_match_js_controller() -> TestResult {
    for scenario in scenarios()? {
        replay(&scenario)?;
    }
    Ok(())
}

fn declined() -> ApprovalDecision {
    ApprovalDecision::Denied {
        reason: DECLINED.to_owned(),
    }
}

/// Parks a turn's gate on a second thread, responds once the hub shows it
/// parked, and returns the decision the blocked turn received.
fn decide_through(response: Response<'_>) -> Result<ApprovalDecision, Box<dyn Error>> {
    let hub = Arc::new(ApprovalHub::default());
    let mut gate = ParkingApprovalGate::new(Arc::clone(&hub), THREAD, "run-1");
    std::thread::scope(|scope| -> Result<ApprovalDecision, Box<dyn Error>> {
        let turn = scope.spawn(move || gate.decide("call-1", TOOL, &json!({ "text": "hi" })));
        hub.wait_for_parked(1)?;
        hub.respond_to_approval(response)?;
        Ok(turn.join().map_err(|_| "turn thread panicked")??)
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
fn delivered_resume_is_removed_from_pending_suspensions() -> TestResult {
    let hub = ApprovalHub::default();
    std::thread::scope(|scope| -> TestResult {
        let waiter = scope.spawn(|| hub.await_resume("call-1", THREAD, "run-1"));
        hub.wait_for_suspension("call-1", THREAD, "run-1")?;
        hub.respond_to_suspension(json!({ "ok": 1 }), Some("call-1"), Some("run-1"))?;
        waiter.join().map_err(|_| "waiter panicked")??;
        Ok(())
    })?;
    if hub
        .respond_to_suspension(json!({}), Some("call-1"), Some("run-1"))?
        .is_some()
    {
        return Err("resume was delivered twice".into());
    }
    Ok(())
}

#[test]
fn resume_is_keyed_by_exact_run() -> TestResult {
    let hub = ApprovalHub::default();
    std::thread::scope(|scope| -> TestResult {
        let waiter = scope.spawn(|| hub.await_resume("call-1", THREAD, "run-1"));
        hub.wait_for_suspension("call-1", THREAD, "run-1")?;
        if hub
            .respond_to_suspension(json!({}), Some("call-1"), Some("run-2"))?
            .is_some()
        {
            return Err("resume for run-2 reached run-1 suspension".into());
        }
        hub.respond_to_suspension(json!({}), Some("call-1"), Some("run-1"))?;
        waiter.join().map_err(|_| "waiter panicked")??;
        Ok(())
    })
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
    let mut first = ParkingApprovalGate::new(Arc::clone(&hub), THREAD, "run-1");
    let mut second = ParkingApprovalGate::new(Arc::clone(&hub), THREAD, "run-1");
    std::thread::scope(|scope| -> TestResult {
        let turn_one = scope.spawn(move || first.decide("call-1", TOOL, &json!({})));
        let turn_two = scope.spawn(move || second.decide("call-2", TOOL, &json!({})));
        hub.wait_for_parked(2)?;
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
        let second_decision = turn_two.join().map_err(|_| "turn two panicked")??;
        if second_decision != declined() {
            return Err(format!("call-2 delivered {second_decision:?}").into());
        }
        hub.respond_to_approval(Response {
            decision: Some("approve"),
            call: Some("call-1"),
            ..Response::default()
        })?;
        let first_decision = turn_one.join().map_err(|_| "turn one panicked")??;
        if first_decision != ApprovalDecision::Approved {
            return Err(format!("call-1 delivered {first_decision:?}").into());
        }
        Ok(())
    })
}

#[test]
fn suspension_blocks_until_resume_delivers_data() -> TestResult {
    let hub = Arc::new(ApprovalHub::default());
    let data = json!({ "action": "approved", "note": "go ahead" });
    std::thread::scope(|scope| -> TestResult {
        let waiter = {
            let hub = Arc::clone(&hub);
            scope.spawn(move || hub.await_resume("call-1", THREAD, "run-1"))
        };
        hub.wait_for_suspension("call-1", THREAD, "run-1")?;
        hub.respond_to_suspension(data.clone(), Some("call-1"), Some("run-1"))?;
        let resume = waiter.join().map_err(|_| "suspended turn panicked")??;
        if resume.data != data || resume.call != "call-1" || resume.run != "run-1" {
            return Err(format!("resume delivered {resume:?}").into());
        }
        Ok(())
    })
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
