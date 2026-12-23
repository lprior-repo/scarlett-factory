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
    let plan = prepare_replay("restart", OUTPUT, RUN, true, &snapshot, None)
        .expect("reconstructable native restart");

    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = &prepared.outcome;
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
    let outcome = &prepared.outcome;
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
    let plan =
        prepare_replay("restart", OUTPUT, RUN, true, &snapshot, None).expect("before first step");
    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = &prepared.outcome;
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
    let plan = prepare_replay("time-travel", INPUT, RUN, true, &snapshot, Some(&body))
        .expect("persisted failed first step is replayable");
    let prepared = plan.execute(21, &HeaderMap::new());
    let outcome = &prepared.outcome;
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
    let plan = prepare_replay("time-travel", OUTPUT, RUN, true, &snapshot, Some(&body))
        .expect("valid persisted target");
    let headers = HeaderMap::new();
    let prepared = plan.execute(21, &headers);
    let outcome = &prepared.outcome;
    assert_eq!(outcome["steps"][CYBER], previous);
    assert_eq!(outcome["stepExecutionPath"], json!([CYBER, REPLY]));
    assert_eq!(outcome["result"]["messageList"]["messages"], json!([]));
    assert_eq!(outcome["result"]["stepNumber"], 42);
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
    rejected(
        "time-travel",
        INPUT,
        true,
        &suspended,
        Some(&json!({"step":TASK})),
        ReplayError::WrongState,
    );
}

#[test]
fn generic_resume_refuses_processor_suspension_and_foreign_checkpoints() {
    for (workflow, workflow_id, step) in [
        (ProcessorWorkflow::Input, INPUT, TASK),
        (ProcessorWorkflow::Output, OUTPUT, CYBER),
    ] {
        let mut suspended = seeded(workflow, "suspended", json!({"phase":"input"}), &[step]);
        suspended["suspendedPaths"][step] = json!([0]);
        suspended["context"][step] = json!({"status":"suspended","startedAt":1,"suspendedAt":2});
        let body = json!({"step":step,"resumeData":{"approved":true}});
        for (id, native, expected) in [
            (workflow_id, true, ReplayError::UnsupportedContinuation),
            (workflow_id, false, ReplayError::ForeignRun),
            ("factory-board", true, ReplayError::UnsupportedWorkflow),
        ] {
            rejected("resume", id, native, &suspended, Some(&body), expected);
        }
    }
}

#[test]
fn generic_resume_refuses_terminal_processor_runs() {
    for status in ["success", "failed", "canceled"] {
        let snapshot = seeded(ProcessorWorkflow::Output, status, json!({}), &[]);
        rejected(
            "resume",
            OUTPUT,
            true,
            &snapshot,
            None,
            ReplayError::WrongState,
        );
    }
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
            "time-travel",
            OUTPUT,
            true,
            &failed,
            Some(&json!({"step":invalid})),
            ReplayError::InvalidStep,
        );
    }
    rejected(
        "time-travel",
        OUTPUT,
        true,
        &failed,
        Some(&json!({"step":REPLY})),
        ReplayError::StepNotInCheckpoint,
    );
    rejected(
        "time-travel",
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
        "time-travel",
        OUTPUT,
        true,
        &failed,
        Some(&json!({"step":CYBER})),
        ReplayError::InvalidCheckpoint,
    );
}
