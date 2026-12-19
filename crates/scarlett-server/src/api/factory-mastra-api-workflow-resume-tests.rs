use axum::body::to_bytes;

use super::*;

const INPUT: &str = "code-agent-input-processor";
const OUTPUT: &str = "code-agent-output-processor";
const RUN: &str = "native-replay";
const TASK: &str = "processor:task-state";
const CYBER: &str = "processor:cyber-refusal-handler";
const REPLY: &str = "processor:factory-reply-credential";

fn seeded(workflow: ProcessorWorkflow, status: &str, input: Value, path: &[&str]) -> Value {
    let graph = workflow
        .steps()
        .iter()
        .map(
            |id| json!({"type":"step","step":{"id":id,"component":"PROCESSOR","canSuspend":false}}),
        )
        .collect::<Vec<_>>();
    json!({
        "runId": RUN, "status": status, "serializedStepGraph": graph,
        "stepExecutionPath": path, "activePaths": path.len().checked_sub(1).into_iter().collect::<Vec<_>>(),
        "context":{"input":input}, "value":{"aPersistedState":true}, "activeStepsPath":{},
        "suspendedPaths":{}, "waitingPaths":{}, "resumeLabels":{}
    })
}

fn success(output: Value) -> Value {
    json!({"status":"success","startedAt":1,"endedAt":2,"output":output})
}

fn rejected(
    route: &str,
    workflow: &str,
    native: bool,
    snapshot: &Value,
    body: Option<&Value>,
    expected: ReplayError,
) {
    match prepare_replay(route, workflow, RUN, native, snapshot, body) {
        Err(error) => assert_eq!(error, expected),
        Ok(_) => panic!("{route} unexpectedly created a replay plan"),
    }
}

#[test]
fn running_restart_preserves_checkpointed_prefix_and_runs_exact_output_hook() {
    let input = json!({"phase":"outputStep", "messages":[], "stepNumber":17});
    let mut snapshot = seeded(
        ProcessorWorkflow::Output,
        "running",
        input.clone(),
        &[CYBER, REPLY],
    );
    let previous = success(json!({"notWorkflowInput":"retain this exact completed output"}));
    snapshot["context"][CYBER] = previous.clone();
    snapshot["context"][REPLY] = json!({"status":"running","startedAt":3});
    snapshot["activeStepsPath"][REPLY] = json!([1]);
    let plan = prepare_replay("restart-async", OUTPUT, RUN, true, &snapshot, None)
        .expect("reconstructable native restart");
    assert!(plan.requires_checkpoint());
    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = prepared.outcome().expect("checkpoint candidate");
    assert_eq!(outcome["input"], input);
    assert_eq!(outcome["stepExecutionPath"], json!([CYBER, REPLY]));
    assert_eq!(outcome["steps"][CYBER], previous);
    assert_eq!(outcome["steps"][REPLY]["status"], "success");
    assert_eq!(outcome["steps"][REPLY]["startedAt"], 21);
    assert_eq!(outcome["result"]["messageList"]["messages"], json!([]));
    assert_eq!(outcome["result"]["stepNumber"], 17);
    assert!(outcome["steps"].get(TASK).is_none());
}

#[test]
fn restart_at_idle_boundary_does_not_rerun_completed_step() {
    let input = json!({"phase":"outputStep", "messages":[]});
    let mut snapshot = seeded(ProcessorWorkflow::Output, "running", input, &[CYBER]);
    let previous = success(json!({"fromFirstExecution":true}));
    snapshot["context"][CYBER] = previous.clone();
    let plan = prepare_replay("restart", OUTPUT, RUN, true, &snapshot, None)
        .expect("checkpoint after first step and before second");
    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = prepared.outcome().expect("executed outcome");
    assert_eq!(outcome["steps"][CYBER], previous);
    assert_eq!(outcome["steps"][REPLY]["startedAt"], 21);
    assert_eq!(outcome["stepExecutionPath"], json!([CYBER, REPLY]));
}

#[test]
fn restart_stops_on_real_processor_failure() {
    let snapshot = seeded(
        ProcessorWorkflow::Output,
        "running",
        json!({"phase":"outputStep"}),
        &[],
    );
    let plan = prepare_replay("restart-async", OUTPUT, RUN, true, &snapshot, None)
        .expect("before first step");
    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = prepared
        .outcome()
        .expect("failure is a checkpoint candidate");
    assert_eq!(outcome["status"], "failed");
    assert_eq!(outcome["error"]["code"], "PROCESSOR_MISSING_MESSAGE_LIST");
    assert_eq!(outcome["steps"][CYBER]["error"], outcome["error"]);
    assert_eq!(outcome["stepExecutionPath"], json!([CYBER]));
    assert!(outcome["steps"].get(REPLY).is_none());
}

#[test]
fn time_travel_from_failed_start_keeps_missing_input_missing() {
    let mut snapshot = seeded(ProcessorWorkflow::Input, "failed", Value::Null, &[TASK]);
    snapshot["context"] = json!({});
    let error = json!({
        "message":"Cannot destructure property 'phase' of 'input' as it is undefined.",
        "name":"TypeError"
    });
    snapshot["context"][TASK] = json!({"status":"failed","startedAt":1,"endedAt":2,"error":error});
    snapshot["error"] = error.clone();
    let body = json!({"step":TASK});
    let plan = prepare_replay(
        "time-travel-async",
        INPUT,
        RUN,
        true,
        &snapshot,
        Some(&body),
    )
    .expect("persisted failed first step is replayable");
    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = prepared.outcome().expect("checkpoint candidate");
    assert_eq!(outcome["status"], "failed");
    assert_eq!(outcome["error"], error);
    assert_eq!(outcome["steps"][TASK]["startedAt"], 21);
    assert!(outcome.get("input").is_none());
    assert!(outcome["steps"].get("input").is_none());
}

#[tokio::test]
async fn time_travel_reruns_only_selected_suffix_with_observe_step_id() {
    let input = json!({"phase":"outputStep","messages":[],"stepNumber":42});
    let mut snapshot = seeded(ProcessorWorkflow::Output, "success", input, &[CYBER, REPLY]);
    let previous = success(json!({"retain":true}));
    snapshot["context"][CYBER] = previous.clone();
    snapshot["context"][REPLY] = success(json!({"old":"replace"}));
    snapshot["result"] = json!({"old":"replace"});
    let body = json!({"step":[REPLY]});
    let plan = prepare_replay(
        "time-travel-stream",
        OUTPUT,
        RUN,
        true,
        &snapshot,
        Some(&body),
    )
    .expect("valid persisted target");
    let headers = HeaderMap::new();
    let prepared = plan.execute(21, &headers);
    let outcome = prepared.outcome().expect("checkpoint candidate");
    assert_eq!(outcome["steps"][CYBER], previous);
    assert_eq!(outcome["stepExecutionPath"], json!([CYBER, REPLY]));
    assert_eq!(outcome["result"]["messageList"]["messages"], json!([]));
    assert_eq!(outcome["result"]["stepNumber"], 42);
    let observed = super::super::factory_mastra_api_workflow_stream::respond_run(
        OUTPUT, RUN, outcome, false, &headers,
    );
    let replay = frames(prepared.into_response(&headers)).await;
    let observed = frames(observed).await;
    let [start, step_start, step_result, finish] = replay.as_slice() else {
        panic!("time-travel stream should only emit one live step: {replay:?}");
    };
    assert_eq!(start["type"], "workflow-start");
    assert_eq!(step_start["payload"]["id"], REPLY);
    assert_eq!(step_result["payload"]["id"], REPLY);
    assert_eq!(
        step_result["payload"]["stepCallId"],
        step_start["payload"]["stepCallId"]
    );
    assert_eq!(observed.get(4), Some(step_result));
    assert_eq!(finish["payload"]["finalWorkflowResult"]["stepNumber"], 42);
}

#[test]
fn rejects_foreign_or_unreconstructable_replays() {
    let mut running = seeded(ProcessorWorkflow::Output, "running", json!({}), &[]);
    rejected(
        "restart",
        OUTPUT,
        false,
        &running,
        None,
        ReplayError::ForeignRun,
    );
    rejected(
        "restart",
        INPUT,
        true,
        &running,
        None,
        ReplayError::InvalidCheckpoint,
    );
    rejected(
        "restart",
        "unregistered",
        true,
        &running,
        None,
        ReplayError::UnsupportedWorkflow,
    );
    running["runId"] = json!("different-run");
    rejected(
        "restart",
        OUTPUT,
        true,
        &running,
        None,
        ReplayError::InvalidCheckpoint,
    );
    running["runId"] = json!(RUN);
    running["activeStepsPath"][REPLY] = json!([1]);
    rejected(
        "restart",
        OUTPUT,
        true,
        &running,
        None,
        ReplayError::InvalidCheckpoint,
    );
    running["activeStepsPath"] = json!({});
    running["serializedStepGraph"][0]["step"]["canSuspend"] = json!(true);
    rejected(
        "restart",
        OUTPUT,
        true,
        &running,
        None,
        ReplayError::InvalidCheckpoint,
    );

    let mut suspended = seeded(
        ProcessorWorkflow::Input,
        "suspended",
        json!({"phase":"input"}),
        &[],
    );
    suspended["suspendedPaths"][TASK] = json!([0]);
    suspended["context"][TASK] = json!({"status":"suspended","startedAt":1,"suspendedAt":2});
    let resume = json!({"step":TASK,"resumeData": {"allow": true}});
    for route in ["resume", "resume-async", "resume-no-wait", "resume-stream"] {
        rejected(
            route,
            INPUT,
            true,
            &suspended,
            Some(&resume),
            ReplayError::UnsupportedContinuation,
        );
    }
    rejected(
        "time-travel-async",
        INPUT,
        true,
        &suspended,
        Some(&json!({"step":TASK})),
        ReplayError::WrongState,
    );
}

#[test]
fn time_travel_distinguishes_invalid_step_from_unreached_step_and_rejects_overrides() {
    let input = json!({"phase":"outputStep"});
    let mut failed = seeded(ProcessorWorkflow::Output, "failed", input.clone(), &[CYBER]);
    let error = json!({"code":"PROCESSOR_MISSING_MESSAGE_LIST"});
    failed["context"][CYBER] = json!({"status":"failed","startedAt":1,"endedAt":2,"error":error});
    failed["error"] = error;
    for invalid in [json!(TASK), json!([]), json!([CYBER, REPLY]), json!(42)] {
        rejected(
            "time-travel-async",
            OUTPUT,
            true,
            &failed,
            Some(&json!({"step":invalid})),
            ReplayError::InvalidStep,
        );
    }
    rejected(
        "time-travel-async",
        OUTPUT,
        true,
        &failed,
        Some(&json!({"step":REPLY})),
        ReplayError::StepNotInCheckpoint,
    );
    rejected(
        "time-travel-async",
        OUTPUT,
        true,
        &failed,
        Some(&json!({"step":CYBER,"inputData":{"phase":"outputStep","messages":[]}})),
        ReplayError::UnsupportedOptions,
    );
    failed
        .as_object_mut()
        .expect("checkpoint object")
        .remove("value");
    rejected(
        "time-travel-async",
        OUTPUT,
        true,
        &failed,
        Some(&json!({"step":CYBER})),
        ReplayError::InvalidCheckpoint,
    );
}

#[tokio::test]
async fn captured_terminal_resume_fails_without_step_frames_or_checkpoint() {
    let snapshot = json!({"runId":RUN,"status":"bailed"});
    let plan = prepare_replay("resume-stream", INPUT, RUN, false, &snapshot, None)
        .expect("read-only terminal failure");
    assert!(!plan.requires_checkpoint());
    let headers = HeaderMap::new();
    let prepared = plan.execute(21, &headers);
    assert!(prepared.outcome().is_none());
    let records = frames(prepared.into_response(&headers)).await;
    let [start, finish] = records.as_slice() else {
        panic!("unexpected step frames")
    };
    assert_eq!(start["type"], "workflow-start");
    assert_eq!(finish["payload"]["workflowStatus"], "failed");
    assert_eq!(
        finish["payload"]["metadata"]["error"]["code"],
        "WORKFLOW_RUN_NOT_SUSPENDED"
    );
    assert_eq!(
        finish["payload"]["metadata"]["error"]["details"]["status"],
        "bailed"
    );
}

#[tokio::test]
async fn terminal_restart_returns_only_captured_success_without_running_steps() {
    let snapshot = json!({
        "runId":RUN,"status":"success","context":{"input":{"phase":"outputStep"}},
        "result":{"fromStorage":true}
    });
    let plan = prepare_replay("restart-async", OUTPUT, RUN, false, &snapshot, None)
        .expect("read-only terminal restart");
    assert!(!plan.requires_checkpoint());
    let headers = HeaderMap::new();
    let prepared = plan.execute(21, &headers);
    assert!(prepared.outcome().is_none());
    let response = prepared.into_response(&headers);
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 65_536).await.expect("body");
    let body: Value = serde_json::from_slice(&bytes).expect("JSON response");
    assert_eq!(
        body,
        json!({
            "runId":RUN, "status":"success", "input":{"phase":"outputStep"},
            "steps":{"input":{"phase":"outputStep"}}, "result":{"fromStorage":true}
        })
    );
}

async fn frames(response: Response) -> Vec<Value> {
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 65_536)
        .await
        .expect("stream body");
    let bytes = body.strip_suffix(&[0x1e]).expect("record terminator");
    bytes
        .split(|byte| *byte == 0x1e)
        .map(|data| serde_json::from_slice(data).expect("JSON frame"))
        .collect()
}
