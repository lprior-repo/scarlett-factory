//! Native workflow event streams for the processor runs.
//!
//! Each event is one JSON record followed by `\u{1e}` (RS). NEW events use the `workflow-*`
//! types with `from: "WORKFLOW"`; LEGACY events use bare `start`, `step-*` and `finish`.
//! Shapes: `@mastra/core/dist/run-registry-CCh16a_c.js:10402-10500` (streamLegacy and
//! observeStreamLegacy) and `:18420-18440` (workflow-finish payload).
//! Each run keeps one event list in push order: `stream` appends NEW events, `stream-legacy`
//! appends LEGACY events, `observe` replays the list and closes, and `observe-stream-legacy`
//! replays it and stays open.

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

const RECORD_SEPARATOR: char = '\u{1e}';

type EventCache = HashMap<(String, String), Vec<String>>;

static EVENT_CACHE: LazyLock<Mutex<EventCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn event_cache() -> MutexGuard<'static, EventCache> {
    EVENT_CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn framed(event: &str) -> String {
    let mut framed = String::with_capacity(event.len() + 1);
    framed.push_str(event);
    framed.push(RECORD_SEPARATOR);
    framed
}

pub(super) fn frame(events: &[String]) -> String {
    events.iter().map(|event| framed(event)).collect()
}

fn executed_steps(run: &Value) -> impl Iterator<Item = (&str, &Value)> {
    run["stepExecutionPath"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| (id, &run["steps"][id]))
}

fn step_result(id: &str, call_id: &str, record: &Value, named: bool) -> Value {
    let mut payload = Map::new();
    if named {
        payload.insert("stepName".to_owned(), json!(id));
    }
    payload.insert("id".to_owned(), json!(id));
    payload.insert("stepCallId".to_owned(), json!(call_id));
    payload.insert("startedAt".to_owned(), record["startedAt"].clone());
    payload.insert("status".to_owned(), record["status"].clone());
    let key = if record["status"] == "failed" {
        "error"
    } else {
        "output"
    };
    payload.insert(key.to_owned(), record[key].clone());
    payload.insert("endedAt".to_owned(), record["endedAt"].clone());
    Value::Object(payload)
}

fn new_events(workflow_id: &str, run_id: &str, run: &Value) -> Vec<String> {
    let mut events = vec![
        json!({
            "type": "workflow-start",
            "runId": run_id,
            "from": "WORKFLOW",
            "payload": {"workflowId": workflow_id}
        })
        .to_string(),
    ];
    for (id, record) in executed_steps(run) {
        let call_id = uuid::Uuid::new_v4().to_string();
        events.push(
            json!({
                "type": "workflow-step-start",
                "runId": run_id,
                "from": "WORKFLOW",
                "payload": {
                    "stepName": id,
                    "id": id,
                    "stepCallId": call_id,
                    "startedAt": record["startedAt"],
                    "status": "running"
                }
            })
            .to_string(),
        );
        events.push(
            json!({
                "type": "workflow-step-result",
                "runId": run_id,
                "from": "WORKFLOW",
                "payload": step_result(id, &call_id, record, true)
            })
            .to_string(),
        );
    }
    let mut payload = json!({
        "workflowStatus": run["status"],
        "metadata": {},
        "output": {"usage": {}}
    });
    if run["status"] == "success" {
        payload["finalWorkflowResult"] = run["result"].clone();
    }
    events.push(
        json!({
            "type": "workflow-finish",
            "runId": run_id,
            "from": "WORKFLOW",
            "payload": payload
        })
        .to_string(),
    );
    events
}

fn legacy_events(run_id: &str, run: &Value) -> Vec<String> {
    let mut events = vec![json!({"type": "start", "payload": {"runId": run_id}}).to_string()];
    for (id, record) in executed_steps(run) {
        let call_id = uuid::Uuid::new_v4().to_string();
        events.push(
            json!({
                "type": "step-start",
                "payload": {
                    "id": id,
                    "stepCallId": call_id,
                    "startedAt": record["startedAt"],
                    "status": "running",
                    "request": {}
                }
            })
            .to_string(),
        );
        events.push(
            json!({
                "type": "step-result",
                "payload": step_result(id, &call_id, record, false)
            })
            .to_string(),
        );
        events.push(
            json!({
                "type": "step-finish",
                "payload": {"id": id, "stepCallId": call_id, "metadata": {}}
            })
            .to_string(),
        );
    }
    events.push(json!({"type": "finish", "payload": {"runId": run_id}}).to_string());
    events
}

pub(super) fn respond(body: Body, headers: &HeaderMap) -> Response {
    let mut response =
        (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain")], body).into_response();
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

/// Records a completed processor run as its NEW or LEGACY event sequence, appends it to the
/// run's cache, and returns it as the response body.
pub(super) fn record_run(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    legacy: bool,
    headers: &HeaderMap,
) -> Response {
    let events = if legacy {
        legacy_events(run_id, run)
    } else {
        new_events(workflow_id, run_id, run)
    };
    let body = frame(&events);
    event_cache()
        .entry((workflow_id.to_owned(), run_id.to_owned()))
        .or_default()
        .extend(events);
    respond(Body::from(body), headers)
}

/// Replays a run's cached events. `keep_open` leaves the body open after the replay, as the
/// `observe-stream-legacy` route does.
pub(super) fn observe(
    workflow_id: &str,
    run_id: &str,
    keep_open: bool,
    headers: &HeaderMap,
) -> Response {
    let events = event_cache()
        .get(&(workflow_id.to_owned(), run_id.to_owned()))
        .cloned()
        .unwrap_or_default();
    if keep_open {
        let replay = stream::iter(
            events
                .into_iter()
                .map(|event| Ok::<Bytes, Infallible>(Bytes::from(framed(&event)))),
        );
        return respond(Body::from_stream(replay.chain(stream::pending())), headers);
    }
    respond(Body::from(frame(&events)), headers)
}
