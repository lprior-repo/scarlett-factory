//! Native bodies for the resume, time-travel and restart routes that act on a processor run.
//!
//! Shapes follow `@mastra/core/dist/run-registry-D9D7r98x.cjs`: a resumed step records
//! `resumedAt` and carries `resumePayload` only when resume data was sent (`:4005-4011`);
//! time travel and restart replay every step with the run input as its output
//! (`:4655-4657`, `:5240-5242`). Stream events are the `workflow-step-*` pairs in step order.

use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};

use super::factory_mastra_api_workflow_stream::{frame, respond};
use super::factory_mastra_api_workflows::processor_output;
use super::native_json;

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

/// Routes whose native shape is verified for a run in this status.
pub(super) fn handles(route: &str, snapshot: &Value) -> bool {
    let status = snapshot["status"].as_str();
    match route {
        "resume-async" | "resume-stream" | "time-travel-async" | "time-travel-stream" => {
            status == Some("suspended")
        }
        "restart-async" => status == Some("running"),
        _ => false,
    }
}

/// Everything a resumed or replayed run response is built from.
struct Replay<'a> {
    run_id: &'a str,
    workflow_id: &'a str,
    input: Value,
    /// The stored `processor:task-state` `startedAt`, echoed for the resumed step.
    task_started_at: Value,
    /// `resumeData` from the request; `None` omits `resumePayload` as the original does.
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

/// Native response for a resume, time-travel or restart route on a run in `snapshot`.
/// `body` is the parsed request body, `None` when the request sent none.
pub(super) fn native_response(
    route: &str,
    workflow_id: &str,
    run_id: &str,
    snapshot: &Value,
    body: Option<&Value>,
    now: i64,
    headers: &HeaderMap,
) -> Response {
    let replay = Replay {
        run_id,
        workflow_id,
        input: snapshot["context"]["input"].clone(),
        task_started_at: snapshot["context"][TASK_STATE]["startedAt"].clone(),
        resume_data: body.and_then(|body| body.get("resumeData")).cloned(),
        now,
    };
    match route {
        "resume-stream" | "time-travel-stream" => stream_response(route, &replay, headers),
        "resume-async" => native_json(StatusCode::OK, resume_async(&replay), headers),
        _ => native_json(StatusCode::OK, replay_async(&replay), headers),
    }
}

/// The resumed run: the remaining steps execute through the processor hook over the stored
/// input, then the resumed task-state record is recorded with its resume fields.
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

fn resume_async(replay: &Replay<'_>) -> Value {
    dev::workflow::engine::response(replay.run_id, resume_run(replay))
}

/// The resumed task-state record: it completes with no output and echoes the stored start.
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

/// `time-travel-async` and `restart-async`: every step replays with the run input as output.
fn replay_run(replay: &Replay<'_>) -> dev::workflow::engine::StepRun<'static> {
    dev::workflow::engine::run_steps(
        &all_steps(),
        Some(replay.input.clone()),
        || replay.now,
        |_, input| Ok(input.cloned().unwrap_or(Value::Null)),
    )
}

fn replay_async(replay: &Replay<'_>) -> Value {
    dev::workflow::engine::response(replay.run_id, replay_run(replay))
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

fn start_event(replay: &Replay<'_>) -> String {
    stream_event(
        "workflow-start",
        replay.run_id,
        json!({"workflowId": replay.workflow_id}),
    )
}

fn step_fields(id: &str, call_id: &str, fields: Map<String, Value>) -> Value {
    let mut event = Map::new();
    event.insert("stepName".to_owned(), json!(id));
    event.insert("id".to_owned(), json!(id));
    event.insert("stepCallId".to_owned(), json!(call_id));
    event.extend(fields);
    Value::Object(event)
}

/// One step record in the original's key order. `stepInfo` spreads the stored record before
/// the fresh fields, so the stored `processor:task-state` keeps `status` in the leading slot;
/// fresh records place it after `startedAt`. Resume fields precede the result tail.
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

/// Streams a run's steps: each start and result carries the executed record's `startedAt`,
/// `endedAt` and `output`. Only task-state is stored, so it alone takes the stored status
/// slot, and on resume it also carries the resume fields.
fn step_events(
    run: &dev::workflow::engine::StepRun<'_>,
    replay: &Replay<'_>,
    resume: bool,
    payload: &Value,
    finish: Value,
) -> Vec<String> {
    let mut events = vec![start_event(replay)];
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

/// Streams the events of a stream route as one RS-framed response.
fn stream_response(route: &str, replay: &Replay<'_>, headers: &HeaderMap) -> Response {
    let events = match route {
        "resume-stream" => {
            let run = resume_run(replay);
            let finish = run.outcome.clone().unwrap_or_else(|error| error);
            step_events(&run, replay, true, &json!({}), finish)
        }
        _ => {
            let run = replay_run(replay);
            let finish = run.outcome.clone().unwrap_or_else(|error| error);
            step_events(&run, replay, false, &replay.input, finish)
        }
    };
    respond(Body::from(frame(&events)), headers)
}
