use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub(super) const RECORD_SEPARATOR: char = '\u{1e}';

pub(super) fn frame(events: &[String]) -> String {
    let mut framed = String::new();
    for event in events {
        framed.push_str(event);
        framed.push(RECORD_SEPARATOR);
    }
    framed
}

pub(super) fn executed_step_ids(run: &Value) -> impl Iterator<Item = &str> {
    run["stepExecutionPath"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

fn executed_steps(run: &Value) -> impl Iterator<Item = (&str, &Value)> {
    executed_step_ids(run).map(|id| (id, &run["steps"][id]))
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

fn step_start_payload(id: &str, call_id: &str, record: &Value, older_data: bool) -> Value {
    let mut payload = Map::new();
    if !older_data {
        payload.insert("stepName".to_owned(), json!(id));
    }
    payload.insert("id".to_owned(), json!(id));
    payload.insert("stepCallId".to_owned(), json!(call_id));
    payload.insert("startedAt".to_owned(), record["startedAt"].clone());
    payload.insert("status".to_owned(), json!("running"));
    if older_data {
        payload.insert("request".to_owned(), json!({}));
    }
    Value::Object(payload)
}

fn step_call_id(
    workflow_id: &str,
    run_id: &str,
    step: &str,
    record: &Value,
    index: usize,
) -> String {
    let mut digest = Sha256::new();
    for value in [workflow_id, run_id, step] {
        digest.update(value.len().to_le_bytes());
        digest.update(value.as_bytes());
    }
    digest.update(
        record["startedAt"]
            .as_i64()
            .unwrap_or_default()
            .to_le_bytes(),
    );
    digest.update(index.to_le_bytes());
    let bytes: [u8; 32] = digest.finalize().into();
    let mut id = [0; 16];
    id.copy_from_slice(&bytes[..16]);
    uuid::Builder::from_custom_bytes(id).into_uuid().to_string()
}

pub(super) fn workflow_start(workflow_id: &str, run_id: &str) -> String {
    json!({
        "type": "workflow-start",
        "runId": run_id,
        "from": "WORKFLOW",
        "payload": {"workflowId": workflow_id}
    })
    .to_string()
}

pub(super) fn workflow_step_events(
    workflow_id: &str,
    run_id: &str,
    id: &str,
    record: &Value,
    index: usize,
) -> [String; 2] {
    let call_id = step_call_id(workflow_id, run_id, id, record, index);
    [
        json!({
            "type": "workflow-step-start",
            "runId": run_id,
            "from": "WORKFLOW",
            "payload": step_start_payload(id, &call_id, record, false)
        })
        .to_string(),
        json!({
            "type": "workflow-step-result",
            "runId": run_id,
            "from": "WORKFLOW",
            "payload": step_result(id, &call_id, record, true)
        })
        .to_string(),
    ]
}

pub(super) fn workflow_finish(run_id: &str, run: &Value) -> String {
    let mut payload = json!({
        "workflowStatus": run["status"],
        "metadata": {},
        "output": {"usage": {}}
    });
    if run["status"] == "success" {
        payload["finalWorkflowResult"] = run["result"].clone();
    } else if let Some(error) = run.get("error") {
        payload["metadata"]["error"] = error.clone();
    }
    json!({
        "type": "workflow-finish",
        "runId": run_id,
        "from": "WORKFLOW",
        "payload": payload
    })
    .to_string()
}

fn replay_events(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    older_data: bool,
    start_index: usize,
) -> Vec<String> {
    let mut events = vec![if older_data {
        older_start(run_id)
    } else {
        workflow_start(workflow_id, run_id)
    }];
    for (index, (id, record)) in executed_steps(run).enumerate() {
        if older_data {
            events.extend(older_step_events(workflow_id, run_id, id, record, index));
        } else if index >= start_index {
            let [start, result] = workflow_step_events(workflow_id, run_id, id, record, index);
            events.push(start);
            events.push(result);
        }
    }
    if !matches!(
        run["status"].as_str(),
        Some("pending" | "running" | "suspended")
    ) {
        events.push(if older_data {
            older_finish(run_id)
        } else {
            workflow_finish(run_id, run)
        });
    }
    events
}

pub(super) fn older_start(run_id: &str) -> String {
    json!({"type": "start", "payload": {"runId": run_id}}).to_string()
}

pub(super) fn older_step_events(
    workflow_id: &str,
    run_id: &str,
    id: &str,
    record: &Value,
    index: usize,
) -> [String; 3] {
    let call_id = step_call_id(workflow_id, run_id, id, record, index);
    [
        json!({
            "type": "step-start",
            "payload": step_start_payload(id, &call_id, record, true)
        })
        .to_string(),
        json!({
            "type": "step-result",
            "payload": step_result(id, &call_id, record, false)
        })
        .to_string(),
        json!({
            "type": "step-finish",
            "payload": {"id": id, "stepCallId": call_id, "metadata": {}}
        })
        .to_string(),
    ]
}

pub(super) fn older_finish(run_id: &str) -> String {
    json!({"type": "finish", "payload": {"runId": run_id}}).to_string()
}

pub(super) fn respond(body: Body, headers: &HeaderMap) -> Response {
    let mut response =
        (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain")], body).into_response();
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

pub(super) fn events(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    older_data: bool,
) -> Vec<String> {
    replay_events(workflow_id, run_id, run, older_data, 0)
}

pub(super) fn respond_suffix(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    start_index: usize,
    headers: &HeaderMap,
) -> Response {
    let events = replay_events(workflow_id, run_id, run, false, start_index);
    respond(Body::from(frame(&events)), headers)
}

pub(super) fn respond_run(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    older_data: bool,
    headers: &HeaderMap,
) -> Response {
    let events = events(workflow_id, run_id, run, older_data);
    respond(Body::from(frame(&events)), headers)
}

pub(super) fn respond_observed(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    older_data: bool,
    offset: usize,
    headers: &HeaderMap,
) -> Response {
    let events = events(workflow_id, run_id, run, older_data);
    let suffix = &events[offset.min(events.len())..];
    respond(Body::from(frame(suffix)), headers)
}
