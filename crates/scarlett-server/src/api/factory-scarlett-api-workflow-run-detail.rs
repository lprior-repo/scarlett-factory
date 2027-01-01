use std::borrow::Cow;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::js_date::{instant_from_local_wall_time, to_iso_string};
use scarlett_runtime::pg::    workflow_snapshot_compat::{
    WorkflowRunDetailError, WorkflowRunDetailRow, WorkflowRunDetailTime,
    read_v2_workflow_run_detail_project,
    read_v2_workflow_run_detail_with_header_owner_and_resource,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::super::{factory_hono_query, native_json};

const SELECTABLE: [&str; 6] = [
    "result",
    "error",
    "payload",
    "steps",
    "activeStepsPath",
    "serializedStepGraph",
];
const FIELD_ISSUE: &str = "Invalid field name. Available fields: result, error, payload, steps, activeStepsPath, serializedStepGraph";

#[derive(Default)]
pub(in super::super) struct Fields(Option<u8>);

impl Fields {
    fn includes(&self, field: &str) -> bool {
        self.0.is_none_or(|bits| {
            SELECTABLE
                .iter()
                .position(|key| *key == field)
                .is_some_and(|index| bits & (1u8 << index) != 0)
        })
    }
}

pub(in super::super) fn fields(
    query: Option<&str>,
    headers: &HeaderMap,
) -> Result<Fields, Response> {
    if query.is_some_and(|query| query.len() > 16 * 1024) {
        return Err(super::invalid_query("fields", FIELD_ISSUE, headers));
    }
    let mut query = factory_hono_query::project(query, &["fields"]);
    let Some(values) = query.swap_remove("fields") else {
        return Ok(Fields::default());
    };
    let [value] = values.as_slice() else {
        return Err(super::invalid_query(
            "fields",
            "Invalid input: expected string, received array",
            headers,
        ));
    };
    if value.is_empty() {
        return Ok(Fields::default());
    }
    let bits = value.split(',').try_fold(0, |bits, field| {
        SELECTABLE
            .iter()
            .position(|key| *key == field.trim_matches(js_space))
            .map(|index| bits | (1u8 << index))
    });
    bits.map(|bits| Fields(Some(bits)))
        .ok_or_else(|| super::invalid_query("fields", FIELD_ISSUE, headers))
}

fn js_space(ch: char) -> bool {
    matches!(ch, '\u{0009}'..='\u{000D}' | '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}

pub(in super::super) fn decode_segment(segment: &str) -> Cow<'_, str> {
    match crate::factory_spa::percent_decode(segment) {
        Some(decoded) => decoded,
        None => Cow::Borrowed(segment),
    }
}

pub(in super::super) async fn read_template(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    owner: &str,
    project_id: &str,
    resource_id: Option<&str>,
    fields: Fields,
    error: &str,
    headers: &HeaderMap,
) -> Response {
    match read_v2_workflow_run_detail_with_header_owner_and_resource(
        pool,
        workflow,
        run,
        project_id,
        resource_id,
        super::super::factory_scarlett_api_builder::TEMPLATE_OWNER,
        owner,
    )
    .await
    {
        Ok(Some(row)) => native_json(StatusCode::OK, project(workflow, run, row, fields), headers),
        Ok(None) => super::error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(WorkflowRunDetailError::Budget) => super::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Workflow run detail exceeds the read budget",
            headers,
        ),
        Err(_) => super::error(StatusCode::INTERNAL_SERVER_ERROR, error, headers),
    }
}
pub(in super::super) async fn read(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    fields: Fields,
    error: &str,
    project_id: &str,
    resource_id: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let result =
        read_v2_workflow_run_detail_project(pool, workflow, run, project_id, resource_id).await;
    match result {
        Ok(Some(row)) => native_json(StatusCode::OK, project(workflow, run, row, fields), headers),
        Ok(None) => super::error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(WorkflowRunDetailError::Budget) => super::error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Workflow run detail exceeds the read budget",
            headers,
        ),
        Err(_) => super::error(StatusCode::INTERNAL_SERVER_ERROR, error, headers),
    }
}

fn project(workflow: &str, run: &str, row: WorkflowRunDetailRow, fields: Fields) -> Value {
    let mut result = Map::from_iter([
        ("runId".into(), json!(run)),
        ("workflowName".into(), json!(workflow)),
        ("resourceId".into(), json!(row.resource_id)),
        ("createdAt".into(), json!(format_time(row.created_at))),
        ("updatedAt".into(), json!(format_time(row.updated_at))),
    ]);
    let mut snapshot = into_object(row.snapshot);
    if let Some(status) = snapshot.swap_remove("status") {
        result.insert("status".into(), status);
    }
    if let Some(state) = snapshot
        .swap_remove("value")
        .filter(|state| state.as_object().is_some_and(|object| !object.is_empty()))
    {
        result.insert("initialState".into(), state);
    }
    extend_selected(&mut result, &mut snapshot, &fields, &["result", "error"]);
    let mut context = snapshot
        .swap_remove("context")
        .map_or_else(Map::new, into_object);
    if let Some(payload) = context.shift_remove("input")
        && fields.includes("payload")
    {
        result.insert("payload".into(), payload);
    }
    if fields.includes("steps") {
        result.insert("steps".into(), Value::Object(project_steps(context)));
    }
    extend_selected(
        &mut result,
        &mut snapshot,
        &fields,
        &[
            "activeStepsPath",
            "serializedStepGraph",
            "suspendedPaths",
            "resumeLabels",
            "waitingPaths",
        ],
    );
    Value::Object(result)
}

fn extend_selected(
    result: &mut Map<String, Value>,
    snapshot: &mut Map<String, Value>,
    fields: &Fields,
    keys: &[&str],
) {
    for &field in keys {
        if fields.includes(field)
            && let Some(value) = snapshot.shift_remove(field)
        {
            result.insert(field.into(), value);
        }
    }
}

fn into_object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

fn project_steps(steps: Map<String, Value>) -> Map<String, Value> {
    steps
        .into_iter()
        .filter(|(key, _)| !matches!(key.as_str(), "input" | "__state"))
        .map(|(key, mut value)| {
            clean_step(&mut value);
            (key, value)
        })
        .collect()
}

fn clean_step(value: &mut Value) {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .filter_map(Value::as_object_mut)
            .for_each(clean_result),
        Value::Object(result) => {
            clean_result(result);
            let running = result.get("status").and_then(Value::as_str) == Some("running");
            if result.get("output").is_some_and(Value::is_array) && running {
                result.shift_remove("output");
            } else if let Some(Value::Array(output)) = result.get_mut("output") {
                output
                    .iter_mut()
                    .filter_map(Value::as_object_mut)
                    .for_each(clean_result);
            }
        }
        _ => {}
    }
}

fn clean_result(result: &mut Map<String, Value>) {
    result.shift_remove("__state");
    result.shift_remove("__stateDelta");
    if let Some(Value::Object(mut metadata)) = result.shift_remove("metadata") {
        metadata.shift_remove("nestedRunId");
        metadata.shift_remove("foreachNestedRunIds");
        if !metadata.is_empty() {
            result.insert("metadata".into(), Value::Object(metadata));
        }
    }
    if let Some(meta) = result
        .get_mut("suspendPayload")
        .and_then(|payload| payload.get_mut("__workflow_meta"))
        .and_then(Value::as_object_mut)
    {
        meta.shift_remove("startState");
    }
}

fn format_time(time: Option<WorkflowRunDetailTime>) -> Option<String> {
    match time? {
        WorkflowRunDetailTime::Instant(ms) => Some(to_iso_string(ms)),
        WorkflowRunDetailTime::LocalWallTime(ms) => {
            instant_from_local_wall_time(ms).map(to_iso_string)
        }
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-workflow-run-detail-tests.rs"]
mod tests;
