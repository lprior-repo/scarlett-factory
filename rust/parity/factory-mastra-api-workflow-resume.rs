use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};

use super::factory_mastra_api_workflow_stream::{frame, respond};
use super::native_json;

#[path = "factory-mastra-api-workflow-resume-graph.rs"]
mod graph;
#[path = "factory-mastra-api-workflow-resume-local.rs"]
mod local;

#[cfg(test)]
pub(super) use graph::fixture;
pub(super) use local::{Route, handle};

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

pub(super) fn handles(route: &str, snapshot: &Value) -> bool {
    let status = snapshot["status"].as_str();
    match route {
        "time-travel-async" | "time-travel-stream" => status == Some("suspended"),
        "restart-async" => status == Some("running"),
        _ => false,
    }
}

struct Replay<'a> {
    run_id: &'a str,
    workflow_id: &'a str,
    input: Value,
    now: i64,
}

pub(super) fn native_response(
    route: &str,
    workflow_id: &str,
    run_id: &str,
    snapshot: &Value,
    now: i64,
    headers: &HeaderMap,
) -> Response {
    let replay = Replay {
        run_id,
        workflow_id,
        input: snapshot["context"]["input"].clone(),
        now,
    };
    match route {
        "time-travel-stream" => stream_response(&replay, headers),
        _ => native_json(StatusCode::OK, replay_async(&replay), headers),
    }
}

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

fn step_record(
    stored: bool,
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
    for (key, value) in tail {
        record.insert(key.to_owned(), value);
    }
    record
}

fn step_events(
    run: &dev::workflow::engine::StepRun<'_>,
    replay: &Replay<'_>,
    finish: Value,
) -> Vec<String> {
    let mut events = vec![start_event(replay)];
    for id in all_steps() {
        let call_id = uuid::Uuid::new_v4().to_string();
        let record = run.steps.get(id).unwrap_or(&Value::Null);
        let stored = id == TASK_STATE;
        let started_at = &record["startedAt"];
        let start = step_record(stored, "running", started_at, &replay.input, vec![]);
        let result = step_record(
            stored,
            "success",
            started_at,
            &replay.input,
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

fn stream_response(replay: &Replay<'_>, headers: &HeaderMap) -> Response {
    let run = replay_run(replay);
    let finish = run.outcome.clone().unwrap_or_else(|error| error);
    let events = step_events(&run, replay, finish);
    respond(Body::from(frame(&events)), headers)
}
