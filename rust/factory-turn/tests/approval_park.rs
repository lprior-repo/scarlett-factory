//! Replays `fixtures/approval_controller.json`, captured from the installed
//! `@mastra/core` AgentController by `tests/capture/approval_capture.mjs`, against
//! the port's approval registry. Each scenario's operations run in order; the
//! returned values, parked rows, claim results, resume deliveries, and gate
//! decisions must equal what the JS controller returned.

use std::error::Error;

use factory_turn::approval_park::{ApprovalRegistry, ParkingApprovalGate, Resume};
use factory_turn::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/approval_controller.json");
/// Number of scenarios the capture driver emits. A change here means the
/// fixture was recaptured and the port's coverage must be re-read.
const SCENARIO_COUNT: usize = 22;
const THREAD: &str = "<thread>";
const TOOL: &str = "echo";

fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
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
        "ctrlRespond" => Ok(registry.respond(
            str_arg(args, "decision"),
            str_arg(args, "toolCallId").unwrap_or_default(),
            None,
            None,
        )),
        "respond" => Ok(registry.respond(
            str_arg(args, "decision"),
            str_arg(args, "toolCallId").unwrap_or_default(),
            str_arg(args, "threadId"),
            str_arg(args, "runId"),
        )),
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
    let mut registry = ApprovalRegistry::default();
    let arms = scenario["gates"].as_array().cloned().unwrap_or_default();
    for slot in &arms {
        let call = slot["toolCallId"].as_str().unwrap_or_default();
        let run = slot["runId"].as_str().unwrap_or_default();
        registry.arm(call, TOOL, THREAD, run, &Value::Null);
    }
    for (call, run) in suspensions(scenario) {
        registry.register_suspension(&call, THREAD, &run);
    }
    let ops = scenario["ops"].as_array().cloned().unwrap_or_default();
    for (index, record) in ops.iter().enumerate() {
        let op = record["op"].as_str().unwrap_or_default();
        let args = &record["args"];
        let got = run_op(&mut registry, op, args).map_err(|e| format!("{name} op {index}: {e}"))?;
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
        let got = decision_label(registry.decision_for(call, THREAD, run));
        if got != want {
            return Err(format!("{name} gate {call}/{run}: got {got}, JS decided {want}").into());
        }
    }
    let want_resumes = scenario["resumeCalls"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let got_resumes: Vec<Value> = registry.resumes().iter().map(resume_json).collect();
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

#[test]
fn parking_gate_waits_for_delivered_decision() -> TestResult {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", TOOL, THREAD, "run-1", &json!({ "text": "hi" }));
    let mut gate = ParkingApprovalGate::new(registry, THREAD, "run-1");
    if gate
        .decide("call-1", TOOL, &json!({ "text": "hi" }))
        .is_ok()
    {
        return Err("decide returned a decision before one was delivered".into());
    }
    gate.registry_mut()
        .respond(Some("decline"), "call-1", Some(THREAD), Some("run-1"));
    let decision = gate.decide("call-1", TOOL, &json!({ "text": "hi" }))?;
    if decision
        != (ApprovalDecision::Denied {
            reason: "Tool call was not approved by the user".to_owned(),
        })
    {
        return Err(format!("decline delivered {decision:?}").into());
    }
    Ok(())
}

fn declined_for(thread: &str, run: &str) -> ApprovalRegistry {
    let mut registry = ApprovalRegistry::default();
    registry.arm("call-1", TOOL, thread, run, &json!({}));
    registry.respond(Some("decline"), "call-1", Some(thread), Some(run));
    registry
}

#[test]
fn parking_gate_keys_thread_and_run_without_swapping() -> TestResult {
    let mut swapped =
        ParkingApprovalGate::new(declined_for("thread-a", "run-b"), "run-b", "thread-a");
    if swapped.decide("call-1", TOOL, &json!({})).is_ok() {
        return Err("a gate keyed by swapped thread and run received the decision".into());
    }
    let mut exact =
        ParkingApprovalGate::new(declined_for("thread-a", "run-b"), "thread-a", "run-b");
    let decision = exact.decide("call-1", TOOL, &json!({}))?;
    if decision
        != (ApprovalDecision::Denied {
            reason: "Tool call was not approved by the user".to_owned(),
        })
    {
        return Err(format!("exact thread and run delivered {decision:?}").into());
    }
    Ok(())
}
