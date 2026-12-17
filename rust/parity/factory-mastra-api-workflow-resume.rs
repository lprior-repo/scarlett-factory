use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_mastra_api_workflow_stream::{frame, respond};
use super::factory_mastra_api_workflows::{processor_output, processor_step_ids};
use super::native_json;

const COMPLETED_STATUSES: [&str; 5] = ["success", "failed", "canceled", "tripwire", "bailed"];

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

pub(super) fn handles(route: &str, snapshot: &Value) -> bool {
    let status = snapshot["status"].as_str();
    match route {
        "resume-async" | "resume-stream" => status == Some("suspended"),
        "time-travel-async" | "time-travel-stream" => status != Some("running"),
        "restart-async" => status == Some("running"),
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

pub(super) async fn native_response(
    pool: &PgPool,
    route: &str,
    workflow_id: &str,
    run_id: &str,
    snapshot: &Value,
    body: Option<&Value>,
    now: i64,
    headers: &HeaderMap,
) -> Response {
    if matches!(route, "time-travel-async" | "time-travel-stream")
        && snapshot["status"]
            .as_str()
            .is_some_and(|status| COMPLETED_STATUSES.contains(&status))
    {
        let empty_body = Value::Object(Map::new());
        let body = body.unwrap_or(&empty_body);
        return completed_time_travel(
            pool,
            route,
            workflow_id,
            run_id,
            snapshot,
            body,
            now,
            headers,
        )
        .await;
    }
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

async fn completed_time_travel(
    pool: &PgPool,
    route: &str,
    workflow_id: &str,
    run_id: &str,
    _snapshot: &Value,
    body: &Value,
    now: i64,
    headers: &HeaderMap,
) -> Response {
    let Some(full_steps) = processor_step_ids(workflow_id) else {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": "native_route_unavailable"}),
            headers,
        );
    };
    let target_steps: Vec<String> = match body.get("step") {
        Some(Value::String(step)) => step.split('.').map(str::to_owned).collect(),
        Some(Value::Array(steps)) => steps
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => vec![],
    };
    let Some(first_step) = target_steps.first() else {
        return invalid_time_travel_step(headers);
    };
    let joined = target_steps.join(".");
    let Some(target_index) = full_steps.iter().position(|step| *step == first_step.as_str()) else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": format!(
                "Cannot time travel to step '{first_step}': the step does not exist in the current execution graph. Requested path: '{joined}'. The stored snapshot has not been modified."
            )}),
            headers,
        );
    };
    // Every nested path segment must also resolve against the graph, so a bogus tail fails
    // closed instead of being silently dropped once the first segment matches.
    for segment in &target_steps[1..] {
        if !full_steps.iter().any(|step| *step == segment.as_str()) {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!(
                    "Cannot time travel to step '{joined}': nested path segment '{segment}' does not exist in the current execution graph. The stored snapshot has not been modified."
                )}),
                headers,
            );
        }
    }
    let execution_steps = &full_steps[target_index..];

    // DB phase 1: read the exact current snapshot the settlement below compares against.
    let prior: Value = match sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": format!("Snapshot not found for run {run_id}")}),
                headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Error getting workflow run"}),
                headers,
            );
        }
    };

    let prior_status = prior
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if prior_status == "running" {
        return native_json(
            StatusCode::CONFLICT,
            json!({
                "code": "WORKFLOW_TIME_TRAVEL_RUN_RUNNING",
                "error": "This workflow run is still running, cannot time travel"
            }),
            headers,
        );
    }

    // Pure computation only: no await between reading the exact snapshot above and the
    // compare-and-replace below, so the settlement is atomic against `prior`.
    let context = prior
        .get("context")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let input_data = body.get("inputData").cloned();
    // An explicit inputData replaces the stored input only for a single-step target; a nested
    // path's inputData belongs to the inner step, matching createTimeTravelExecutionParams.
    let replaces_input = target_steps.len() == 1 && input_data.is_some();
    let envelope_input = context
        .get(first_step.as_str())
        .and_then(|record| record.get("payload"))
        .cloned()
        .or_else(|| {
            if replaces_input {
                input_data.clone()
            } else {
                None
            }
        })
        .or_else(|| context.get("input").cloned())
        .unwrap_or(Value::Null);
    let execution_input = if target_index == 0 {
        envelope_input.clone()
    } else {
        let previous = full_steps[target_index - 1];
        let previous_record = context.get(previous);
        let previous_status = previous_record
            .and_then(|record| record.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("success");
        if COMPLETED_STATUSES.contains(&previous_status) {
            previous_record
                .and_then(|record| record.get("output").cloned())
                .or_else(|| input_data.clone())
                .unwrap_or(Value::Object(Map::new()))
        } else {
            Value::Null
        }
    };

    let run = dev::workflow::engine::run_steps(
        execution_steps,
        Some(execution_input.clone()),
        || now,
        |step_id, input| processor_output(workflow_id, step_id, input),
    );
    let status = if run.outcome.is_ok() {
        "success"
    } else {
        "failed"
    };

    let mut merged_steps = Map::new();
    merged_steps.insert("input".to_owned(), execution_input.clone());
    for step in &full_steps[..target_index] {
        if let Some(record) = context.get(*step) {
            merged_steps.insert((*step).to_owned(), record.clone());
        }
    }
    for step in &run.path {
        if let Some(record) = run.steps.get(*step) {
            merged_steps.insert((*step).to_owned(), record.clone());
        }
    }

    let mut execution_path: Vec<Value> = prior
        .get("stepExecutionPath")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for step in &run.path {
        execution_path.push(json!(step));
    }

    let mut updated = prior.clone();
    if let Some(map) = updated.as_object_mut() {
        map.insert("status".to_owned(), json!(status));
        map.insert("steps".to_owned(), Value::Object(merged_steps.clone()));
        map.insert(
            "stepExecutionPath".to_owned(),
            Value::Array(execution_path.clone()),
        );
        map.insert("timestamp".to_owned(), json!(now));
        match &run.outcome {
            Ok(result) => {
                map.insert("result".to_owned(), result.clone());
                map.remove("error");
            }
            Err(error) => {
                map.insert("error".to_owned(), error.clone());
                map.remove("result");
            }
        }
        // Persist the authoritative context: the execution input plus every replayed step
        // record, so the next time travel / resume reads fresh state, not the pre-travel snapshot.
        if let Some(context_map) = map.get_mut("context").and_then(Value::as_object_mut) {
            context_map.insert("input".to_owned(), execution_input.clone());
            for step in &run.path {
                if let Some(record) = run.steps.get(*step) {
                    context_map.insert((*step).to_owned(), record.clone());
                }
            }
        }
    }

    // DB phase 2: one atomic compare-and-replace against the exact snapshot just read, with the
    // authoritative updatedAt columns. A concurrent cancel, replay, or trigger that moved the row
    // makes the exact `snapshot = prior` predicate miss, surfaced as a conflict below.
    let settled = sqlx::query_scalar::<_, Value>(
        r#"UPDATE mastra_workflow_snapshot
              SET snapshot = $3::jsonb,
                  "updatedAt" = now() AT TIME ZONE 'UTC',
                  "updatedAtZ" = now()
            WHERE workflow_name = $1 AND run_id = $2 AND snapshot = $4::jsonb
            RETURNING snapshot"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(&updated)
    .bind(&prior)
    .fetch_optional(pool)
    .await;

    match settled {
        Ok(Some(_)) => match route {
            "time-travel-stream" => {
                let events = completed_stream_events(workflow_id, run_id, &run, status, &merged_steps);
                respond(Body::from(frame(&events)), headers)
            }
            _ => {
                let mut body = Map::new();
                body.insert("input".to_owned(), execution_input);
                match &run.outcome {
                    Ok(result) => {
                        body.insert("result".to_owned(), result.clone());
                    }
                    Err(error) => {
                        body.insert("error".to_owned(), error.clone());
                    }
                }
                body.insert("runId".to_owned(), json!(run_id));
                body.insert("status".to_owned(), json!(status));
                body.insert("stepExecutionPath".to_owned(), Value::Array(execution_path));
                body.insert("steps".to_owned(), Value::Object(merged_steps));
                native_json(StatusCode::OK, Value::Object(body), headers)
            }
        },
        // The exact snapshot no longer matches: a concurrent writer moved the row between the
        // read and the replace. Re-read to name the status the run actually landed in.
        Ok(None) => {
            let current_status = sqlx::query_scalar::<_, Option<String>>(
                "SELECT snapshot->>'status' FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
            )
            .bind(workflow_id)
            .bind(run_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            match current_status {
                Some(actual) => native_json(
                    StatusCode::CONFLICT,
                    json!({
                        "code": "WORKFLOW_TIME_TRAVEL_ALREADY_CLAIMED",
                        "error": format!(
                            "This workflow run was already claimed by another caller. Workflow \"{workflow_id}\" run \"{run_id}\" moved from \"{prior_status}\" to \"{actual}\" before this time travel could settle. Only one timeTravel() call may run at a time; re-read the run state before time travelling again."
                        )
                    }),
                    headers,
                ),
                None => native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": format!(
                        "No snapshot found for this workflow run: {workflow_id} {run_id}"
                    )}),
                    headers,
                ),
            }
        }
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Error getting workflow run"}),
            headers,
        ),
    }
}

fn invalid_time_travel_step(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid input", "step": "Invalid input"}),
        headers,
    )
}

fn completed_stream_events(
    workflow_id: &str,
    run_id: &str,
    run: &dev::workflow::engine::StepRun<'_>,
    status: &str,
    merged_steps: &Map<String, Value>,
) -> Vec<String> {
    let mut events = vec![stream_event(
        "workflow-start",
        run_id,
        json!({"workflowId": workflow_id}),
    )];
    for step in &run.path {
        let call_id = uuid::Uuid::new_v4().to_string();
        let record = merged_steps.get(*step).cloned().unwrap_or(Value::Null);
        let started_at = record.get("startedAt").cloned().unwrap_or(Value::Null);
        let payload = record.get("payload").cloned().unwrap_or(Value::Null);
        let start = json!({
            "status": "running",
            "startedAt": started_at,
            "payload": payload,
        });
        let result = json!({
            "status": record.get("status").cloned().unwrap_or(json!(status)),
            "startedAt": started_at,
            "payload": payload,
            "output": record.get("output").cloned().unwrap_or(Value::Null),
            "endedAt": record.get("endedAt").cloned().unwrap_or(Value::Null),
        });
        events.push(stream_event(
            "workflow-step-start",
            run_id,
            step_fields(step, &call_id, start.as_object().unwrap().clone()),
        ));
        events.push(stream_event(
            "workflow-step-result",
            run_id,
            step_fields(step, &call_id, result.as_object().unwrap().clone()),
        ));
    }
    events.push(stream_event(
        "workflow-finish",
        run_id,
        json!({
            "workflowStatus": status,
            "metadata": {},
            "output": {"usage": {}},
            "finalWorkflowResult": run.outcome.clone().unwrap_or(Value::Null),
        }),
    ));
    events
}
