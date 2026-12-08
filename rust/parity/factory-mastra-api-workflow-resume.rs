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
use super::native_json;

const TASK_STATE: &str = "processor:task-state";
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

fn plain(now: i64, output: Value) -> Value {
    json!({"endedAt": now, "output": output, "startedAt": now, "status": "success"})
}

/// `resume-async`: the resumed task-state record plus the remaining steps, all completed.
fn resume_async(replay: &Replay<'_>) -> Value {
    let mut steps = Map::new();
    steps.insert("input".to_owned(), replay.input.clone());
    let mut task = Map::new();
    task.insert("endedAt".to_owned(), json!(replay.now));
    task.insert("output".to_owned(), json!({}));
    task.insert("payload".to_owned(), json!({}));
    replay.resume_fields(&mut task);
    task.insert("startedAt".to_owned(), replay.task_started_at.clone());
    task.insert("status".to_owned(), json!("success"));
    steps.insert(TASK_STATE.to_owned(), Value::Object(task));
    for id in OTHER_STEPS {
        let mut record = plain(replay.now, json!({}));
        if id == "processor:goal-state" {
            record["payload"] = json!({});
        }
        steps.insert(id.to_owned(), record);
    }
    json!({
        "input": replay.input,
        "result": {},
        "runId": replay.run_id,
        "status": "success",
        "stepExecutionPath": OTHER_STEPS,
        "steps": steps,
    })
}

/// `time-travel-async` and `restart-async`: every step replays with the run input as output.
fn replay_async(replay: &Replay<'_>) -> Value {
    let path = all_steps();
    let mut steps = Map::new();
    steps.insert("input".to_owned(), replay.input.clone());
    for &id in &path {
        steps.insert(id.to_owned(), plain(replay.now, replay.input.clone()));
    }
    json!({
        "input": replay.input,
        "result": replay.input,
        "runId": replay.run_id,
        "status": "success",
        "stepExecutionPath": path,
        "steps": steps,
    })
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

/// `resume-stream`: task-state is resumed first; the other steps run with empty payloads.
fn resume_events(replay: &Replay<'_>) -> Vec<String> {
    let mut events = vec![start_event(replay)];
    for id in all_steps() {
        let call_id = uuid::Uuid::new_v4().to_string();
        let resumed = id == TASK_STATE;
        let started_at = if resumed {
            replay.task_started_at.clone()
        } else {
            json!(replay.now)
        };
        let empty = json!({});
        let start = step_record(
            replay,
            resumed,
            resumed,
            "running",
            &started_at,
            &empty,
            vec![],
        );
        let result = step_record(
            replay,
            resumed,
            resumed,
            "success",
            &started_at,
            &empty,
            vec![("output", json!({})), ("endedAt", json!(replay.now))],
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
    events.push(finish_event(replay.run_id, json!({})));
    events
}

/// `time-travel-stream`: every step replays with the run input as payload and output.
fn replay_events(replay: &Replay<'_>) -> Vec<String> {
    let mut events = vec![start_event(replay)];
    for id in all_steps() {
        let call_id = uuid::Uuid::new_v4().to_string();
        let stored = id == TASK_STATE;
        let now = json!(replay.now);
        let start = step_record(
            replay,
            stored,
            false,
            "running",
            &now,
            &replay.input,
            vec![],
        );
        let result = step_record(
            replay,
            stored,
            false,
            "success",
            &now,
            &replay.input,
            vec![("output", replay.input.clone()), ("endedAt", now.clone())],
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
    events.push(finish_event(replay.run_id, replay.input.clone()));
    events
}

/// Streams the events of a stream route as one RS-framed response.
fn stream_response(route: &str, replay: &Replay<'_>, headers: &HeaderMap) -> Response {
    let events = match route {
        "resume-stream" => resume_events(replay),
        _ => replay_events(replay),
    };
    respond(Body::from(frame(&events)), headers)
}
