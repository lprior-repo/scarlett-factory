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
    retained: Option<&Map<String, Value>>,
) -> Vec<String> {
    let mut events = vec![if older_data {
        older_start(run_id)
    } else {
        workflow_start(workflow_id, run_id)
    }];
    for (index, (id, record)) in executed_steps(run).enumerate() {
        if retained.is_some_and(|steps| steps.contains_key(id)) {
            continue;
        }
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
    super::health::add_cors(headers, response.headers_mut());
    response
}

pub(super) fn events(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    older_data: bool,
) -> Vec<String> {
    replay_events(workflow_id, run_id, run, older_data, 0, None)
}

pub(super) fn respond_suffix(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    start_index: usize,
    headers: &HeaderMap,
) -> Response {
    let events = replay_events(workflow_id, run_id, run, false, start_index, None);
    respond(Body::from(frame(&events)), headers)
}

pub(super) fn respond_replayed(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    retained: &Map<String, Value>,
    headers: &HeaderMap,
) -> Response {
    let events = replay_events(workflow_id, run_id, run, false, 0, Some(retained));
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

#[cfg(test)]
mod listed_behaviour_tests {
    use super::*;

    fn completed_parallel_run() -> Value {
        json!({
            "status":"success", "result":{"total":7},
            "stepExecutionPath":["left","right","join"],
            "steps":{
                "left":{"status":"success","startedAt":10,"endedAt":20,"output":{"n":3}},
                "right":{"status":"success","startedAt":11,"endedAt":21,"output":{"n":4}},
                "join":{"status":"success","startedAt":22,"endedAt":23,"output":{"total":7}}
            }
        })
    }

    #[test]
    fn current_stream_orders_both_branches_join_and_lifecycle_payloads() {
        let encoded = events("flow", "run", &completed_parallel_run(), false);
        let decoded: Vec<Value> = encoded.iter().map(|event| serde_json::from_str(event).expect("event JSON")).collect();
        let types: Vec<&str> = decoded.iter().map(|event| event["type"].as_str().expect("type")).collect();
        assert_eq!(types, ["workflow-start", "workflow-step-start", "workflow-step-result", "workflow-step-start", "workflow-step-result", "workflow-step-start", "workflow-step-result", "workflow-finish"]);
        assert_eq!(decoded[0], json!({"type":"workflow-start","runId":"run","from":"WORKFLOW","payload":{"workflowId":"flow"}}));
        for (index, (node, start, end, output)) in [
            ("left",10,20,json!({"n":3})),
            ("right",11,21,json!({"n":4})),
            ("join",22,23,json!({"total":7})),
        ].into_iter().enumerate() {
            let started = &decoded[1 + index * 2];
            let finished = &decoded[2 + index * 2];
            let call = started["payload"]["stepCallId"].as_str().expect("call ID");
            assert!(uuid::Uuid::parse_str(call).is_ok());
            assert_eq!(started, &json!({"type":"workflow-step-start","runId":"run","from":"WORKFLOW","payload":{"id":node,"stepName":node,"stepCallId":call,"startedAt":start,"status":"running"}}));
            assert_eq!(finished, &json!({"type":"workflow-step-result","runId":"run","from":"WORKFLOW","payload":{"id":node,"stepName":node,"stepCallId":call,"startedAt":start,"endedAt":end,"status":"success","output":output}}));
        }
        assert_eq!(decoded[7], json!({"type":"workflow-finish","runId":"run","from":"WORKFLOW","payload":{"workflowStatus":"success","metadata":{},"output":{"usage":{}},"finalWorkflowResult":{"total":7}}}));
    }

    #[test]
    fn suspended_and_resumed_streams_keep_the_response_run_id() {
        let mut suspended = completed_parallel_run();
        suspended["status"] = json!("suspended");
        suspended["stepExecutionPath"] = json!(["left"]);
        let before: Vec<Value> = events("flow", "same-run", &suspended, false)
            .iter().map(|event| serde_json::from_str(event).expect("event JSON")).collect();
        assert_eq!(before.len(), 3);
        assert!(before.iter().all(|event| event["runId"] == "same-run"));
        assert!(before.iter().all(|event| event["type"] != "workflow-finish"));
        let resumed: Vec<Value> = events("flow", "same-run", &completed_parallel_run(), false)
            .iter().map(|event| serde_json::from_str(event).expect("event JSON")).collect();
        assert!(resumed.iter().all(|event| event["runId"] == "same-run"));
        assert_eq!(resumed.last().expect("terminal event")["payload"]["workflowStatus"], "success");
    }

    #[test]
    fn legacy_stream_orders_branch_results_and_finish_payloads() {
        let encoded = events("flow", "run", &completed_parallel_run(), true);
        let decoded: Vec<Value> = encoded.iter().map(|event| serde_json::from_str(event).expect("event JSON")).collect();
        let types: Vec<&str> = decoded.iter().map(|event| event["type"].as_str().expect("type")).collect();
        assert_eq!(types, ["start","step-start","step-result","step-finish","step-start","step-result","step-finish","step-start","step-result","step-finish","finish"]);
        assert_eq!(decoded[0], json!({"type":"start","payload":{"runId":"run"}}));
        for (index, node) in ["left", "right", "join"].into_iter().enumerate() {
            let start = &decoded[1 + index * 3]["payload"];
            let result = &decoded[2 + index * 3]["payload"];
            let finish = &decoded[3 + index * 3]["payload"];
            assert_eq!(start["id"], node);
            assert_eq!(start["status"], "running");
            assert_eq!(start["request"], json!({}));
            assert_eq!(result["status"], "success");
            assert_eq!(result["output"], completed_parallel_run()["steps"][node]["output"]);
            assert_eq!(finish, &json!({"id":node,"stepCallId":start["stepCallId"],"metadata":{}}));
            assert_eq!(result["stepCallId"], start["stepCallId"]);
        }
        assert_eq!(decoded[10], json!({"type":"finish","payload":{"runId":"run"}}));
    }
}
