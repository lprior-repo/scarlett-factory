use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};

use super::factory_mastra_api_workflow_stream::{frame, respond};
use super::factory_mastra_api_workflows::processor_output;

const TASK_STATE: &str = "processor:task-state";
const GOAL_STATE: &str = "processor:goal-state";
const OTHER_STEPS: [&str; 8] = [
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:mastracode-account-start-notice",
];

fn terminal_resume_status(status: &str) -> bool {
    matches!(status, "success" | "failed" | "bailed" | "canceled" | "tripwire" | "skipped")
}

pub(super) fn handles(route: &str, status: &str) -> bool {
    match route {
        "resume-stream" => status == "suspended" || terminal_resume_status(status),
        "resume-async" | "time-travel-async" | "time-travel-stream" => status == "suspended",
        "restart-async" => status == "running",
        _ => false,
    }
}

struct Replay<'a> {
    run_id: &'a str,
    workflow_id: &'a str,
    input: Value,
    task_started_at: Value,
    resume_data: Option<Value>,
    now: i64,
}

impl Replay<'_> {
    fn resume_fields(&self, record: &mut Map<String, Value>) {
        if let Some(data) = &self.resume_data {
            record.insert("resumePayload".to_owned(), data.clone());
            record.insert("resumedAt".to_owned(), json!(self.now));
        }
    }
}

pub(super) enum PreparedReplay {
    Terminal(Response),
    Stream { outcome: Value, response: Response },
    Json(Value),
}

impl PreparedReplay {
    pub(super) fn outcome(&self) -> Option<&Value> {
        match self {
            Self::Terminal(_) => None,
            Self::Stream { outcome, .. } | Self::Json(outcome) => Some(outcome),
        }
    }

    pub(super) fn into_response(self, headers: &HeaderMap) -> Response {
        match self {
            Self::Terminal(response) | Self::Stream { response, .. } => response,
            Self::Json(outcome) => super::native_json(StatusCode::OK, outcome, headers),
        }
    }
}

pub(super) fn prepare_response(
    route: &str,
    workflow_id: &str,
    run_id: &str,
    snapshot: &Value,
    body: Option<&Value>,
    now: i64,
    headers: &HeaderMap,
) -> PreparedReplay {
    if route == "resume-stream"
        && let Some(status) = snapshot["status"]
            .as_str()
            .filter(|status| terminal_resume_status(status))
    {
        return PreparedReplay::Terminal(terminal_resume_stream(workflow_id, run_id, status, headers));
    }
    let replay = Replay {
        run_id,
        workflow_id,
        input: snapshot["context"]["input"].clone(),
        task_started_at: snapshot["context"][TASK_STATE]["startedAt"].clone(),
        resume_data: body.and_then(|body| body.get("resumeData")).cloned(),
        now,
    };
    let resuming = matches!(route, "resume-stream" | "resume-async");
    let run = if resuming {
        resume_run(&replay)
    } else {
        replay_run(&replay)
    };
    let stream = matches!(route, "resume-stream" | "time-travel-stream")
        .then(|| stream_response(&run, &replay, resuming, headers));
    let outcome = dev::workflow::engine::response(run_id, run);
    match stream {
        Some(response) => PreparedReplay::Stream { outcome, response },
        None => PreparedReplay::Json(outcome),
    }
}

fn resume_run(replay: &Replay<'_>) -> dev::workflow::engine::StepRun<'static> {
    let mut run = dev::workflow::engine::run_steps(
        &OTHER_STEPS,
        Some(replay.input.clone()),
        || replay.now,
        |step_id, input| processor_output(replay.workflow_id, step_id, input),
    );
    if let Some(Value::Object(goal)) = run.steps.get_mut(GOAL_STATE) {
        goal.insert("payload".to_owned(), json!({}));
    }
    run.steps
        .insert(TASK_STATE.to_owned(), task_state_record(replay));
    run
}

fn task_state_record(replay: &Replay<'_>) -> Value {
    let mut task = Map::new();
    task.insert("endedAt".to_owned(), json!(replay.now));
    task.insert("output".to_owned(), json!({}));
    task.insert("payload".to_owned(), json!({}));
    replay.resume_fields(&mut task);
    task.insert("startedAt".to_owned(), replay.task_started_at.clone());
    task.insert("status".to_owned(), json!("success"));
    Value::Object(task)
}

fn replay_run(replay: &Replay<'_>) -> dev::workflow::engine::StepRun<'static> {
    dev::workflow::engine::run_steps(
        &all_steps(),
        Some(replay.input.clone()),
        || replay.now,
        |_, input| Ok(input.cloned().unwrap_or(Value::Null)),
    )
}

fn all_steps() -> Vec<&'static str> {
    std::iter::once(TASK_STATE).chain(OTHER_STEPS).collect()
}

fn stream_event(kind: &str, run_id: &str, payload: Value) -> String {
    json!({"type": kind, "runId": run_id, "from": "WORKFLOW", "payload": payload}).to_string()
}

fn finish_event(run_id: &str, result: Value) -> String {
    stream_event(
        "workflow-finish",
        run_id,
        json!({
            "workflowStatus": "success",
            "metadata": {},
            "output": {"usage": {}},
            "finalWorkflowResult": result,
        }),
    )
}

fn start_event(workflow_id: &str, run_id: &str) -> String {
    stream_event("workflow-start", run_id, json!({"workflowId": workflow_id}))
}

fn terminal_resume_stream(
    workflow_id: &str,
    run_id: &str,
    status: &str,
    headers: &HeaderMap,
) -> Response {
    let message = "This workflow run was not suspended";
    let events = [
        start_event(workflow_id, run_id),
        stream_event(
            "workflow-finish",
            run_id,
            json!({
                "workflowStatus": "failed",
                "metadata": {
                    "errorMessage": message,
                    "error": {
                        "message": message,
                        "domain": "MASTRA_WORKFLOW",
                        "category": "USER",
                        "code": "WORKFLOW_RUN_NOT_SUSPENDED",
                        "details": {"workflowId": workflow_id, "runId": run_id, "status": status}
                    }
                },
                "output": {"usage": {}}
            }),
        ),
    ];
    respond(Body::from(frame(&events)), headers)
}

fn step_fields(id: &str, call_id: &str, fields: Map<String, Value>) -> Value {
    let mut event = Map::new();
    event.insert("stepName".to_owned(), json!(id));
    event.insert("id".to_owned(), json!(id));
    event.insert("stepCallId".to_owned(), json!(call_id));
    event.extend(fields);
    Value::Object(event)
}

fn step_record(
    replay: &Replay<'_>,
    stored: bool,
    resumed: bool,
    status: &str,
    started_at: &Value,
    payload: &Value,
    tail: Vec<(&str, Value)>,
) -> Map<String, Value> {
    let mut record = Map::new();
    if stored {
        record.insert("status".to_owned(), json!(status));
    }
    record.insert("payload".to_owned(), payload.clone());
    record.insert("startedAt".to_owned(), started_at.clone());
    if !stored {
        record.insert("status".to_owned(), json!(status));
    }
    if resumed {
        replay.resume_fields(&mut record);
    }
    for (key, value) in tail {
        record.insert(key.to_owned(), value);
    }
    record
}

fn step_events(
    run: &dev::workflow::engine::StepRun<'_>,
    replay: &Replay<'_>,
    resume: bool,
    payload: &Value,
    finish: Value,
) -> Vec<String> {
    let mut events = vec![start_event(replay.workflow_id, replay.run_id)];
    for id in all_steps() {
        let call_id = uuid::Uuid::new_v4().to_string();
        let record = run.steps.get(id).unwrap_or(&Value::Null);
        let stored = id == TASK_STATE;
        let resumed = resume && stored;
        let started_at = &record["startedAt"];
        let start = step_record(
            replay,
            stored,
            resumed,
            "running",
            started_at,
            payload,
            vec![],
        );
        let result = step_record(
            replay,
            stored,
            resumed,
            "success",
            started_at,
            payload,
            vec![
                ("output", record["output"].clone()),
                ("endedAt", record["endedAt"].clone()),
            ],
        );
        events.push(stream_event(
            "workflow-step-start",
            replay.run_id,
            step_fields(id, &call_id, start),
        ));
        events.push(stream_event(
            "workflow-step-result",
            replay.run_id,
            step_fields(id, &call_id, result),
        ));
    }
    events.push(finish_event(replay.run_id, finish));
    events
}

fn stream_response(
    run: &dev::workflow::engine::StepRun<'_>,
    replay: &Replay<'_>,
    resuming: bool,
    headers: &HeaderMap,
) -> Response {
    let finish = match &run.outcome { Ok(value) | Err(value) => value.clone() };
    let empty = json!({});
    let payload = if resuming { &empty } else { &replay.input };
    let events = step_events(run, replay, resuming, payload, finish);
    respond(Body::from(frame(&events)), headers)
}
