use super::{MAX_TASK_BYTES, error_response};
use crate::ports::PortError;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use serde_json::{Map, Value, json};

use crate::domain::{
    BackgroundTask, HydratedTrigger, IfActive, IfIdle, RunSummary, Schedule, Target, Timing,
};

pub(super) fn iso(milliseconds: i64) -> String {
    Timestamp::from_millisecond(milliseconds).map_or_else(
        |_| "1970-01-01T00:00:00.000Z".to_owned(),
        |date| date.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    )
}

pub(super) fn insert_optional(
    fields: &mut Map<String, Value>,
    name: &str,
    value: Option<impl Into<Value>>,
) {
    if let Some(value) = value {
        fields.insert(name.to_owned(), value.into());
    }
}

pub(super) fn task_json(task: &BackgroundTask) -> Value {
    let mut fields = Map::new();
    fields.insert("id".to_owned(), json!(task.id));
    fields.insert("status".to_owned(), json!(task.status.as_str()));
    fields.insert("toolName".to_owned(), json!(task.tool_name));
    fields.insert("toolCallId".to_owned(), json!(task.tool_call_id));
    fields.insert("args".to_owned(), task.args.clone());
    fields.insert("agentId".to_owned(), json!(task.agent_id));
    fields.insert("runId".to_owned(), json!(task.run_id));
    fields.insert("createdAt".to_owned(), json!(iso(task.created_at)));
    fields.insert("retryCount".to_owned(), json!(task.retry_count));
    fields.insert("maxRetries".to_owned(), json!(task.max_retries));
    fields.insert("timeoutMs".to_owned(), json!(task.timeout_ms));
    insert_optional(&mut fields, "threadId", task.thread_id.clone());
    insert_optional(&mut fields, "resourceId", task.resource_id.clone());
    insert_optional(&mut fields, "result", task.result.clone());
    insert_optional(&mut fields, "error", task.error.clone());
    insert_optional(&mut fields, "startedAt", task.started_at.map(iso));
    insert_optional(&mut fields, "completedAt", task.completed_at.map(iso));
    insert_optional(&mut fields, "suspendPayload", task.suspend_payload.clone());
    insert_optional(&mut fields, "suspendedAt", task.suspended_at.map(iso));
    Value::Object(fields)
}

pub(super) fn run_json(run: &RunSummary) -> Value {
    let mut fields = Map::new();
    fields.insert("status".to_owned(), json!(run.status));
    insert_optional(&mut fields, "startedAt", run.started_at);
    insert_optional(&mut fields, "completedAt", run.completed_at);
    insert_optional(&mut fields, "durationMs", run.duration_ms);
    insert_optional(&mut fields, "error", run.error.clone());
    Value::Object(fields)
}

pub(super) fn schedule_json(schedule: &Schedule, run: Option<&RunSummary>) -> Value {
    let mut fields = Map::new();
    fields.insert("id".to_owned(), json!(schedule.id));
    fields.insert("status".to_owned(), json!(schedule.status.as_str()));
    if schedule.owner.is_none() {
        fields.insert("needsOwner".to_owned(), Value::Bool(true));
    }
    fields.insert("nextFireAt".to_owned(), json!(schedule.next_fire_at));
    fields.insert("createdAt".to_owned(), json!(schedule.created_at));
    fields.insert("updatedAt".to_owned(), json!(schedule.updated_at));
    match &schedule.timing {
        Timing::Cron(cron) => {
            fields.insert("cron".to_owned(), json!(cron));
        }
        Timing::RunAt(run_at) => {
            fields.insert("runAt".to_owned(), json!(run_at));
        }
    }
    insert_optional(&mut fields, "endAt", schedule.end_at);
    insert_optional(&mut fields, "timezone", schedule.timezone.clone());
    insert_optional(&mut fields, "lastFireAt", schedule.last_fire_at);
    insert_optional(&mut fields, "lastRunId", schedule.last_run_id.clone());
    insert_optional(&mut fields, "metadata", schedule.metadata.clone());
    match &schedule.target {
        Target::Report(kind) => { fields.insert("reportKind".to_owned(), json!(kind)); }
        Target::Agent(agent) => {
            fields.insert("agentId".to_owned(), json!(agent.agent_id));
            fields.insert("prompt".to_owned(), json!(agent.prompt));
            insert_optional(&mut fields, "name", agent.name.clone());
            insert_optional(&mut fields, "threadId", agent.thread_id.clone());
            insert_optional(&mut fields, "resourceId", agent.resource_id.clone());
            insert_optional(
                &mut fields,
                "signalType",
                agent.signal_type.map(|kind| kind.as_str()),
            );
            insert_optional(&mut fields, "tagName", agent.tag_name.clone());
            insert_optional(
                &mut fields,
                "attributes",
                agent.attributes.as_ref().map(|attributes| {
                    Value::Object(
                        attributes
                            .0
                            .iter()
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect(),
                    )
                }),
            );
            insert_optional(
                &mut fields,
                "ifActive",
                agent.if_active.as_ref().map(if_active_json),
            );
            insert_optional(
                &mut fields,
                "ifIdle",
                agent.if_idle.as_ref().map(if_idle_json),
            );
            insert_optional(
                &mut fields,
                "providerOptions",
                agent.provider_options.clone(),
            );
        }
        Target::Workflow(workflow) => {
            fields.insert("workflowId".to_owned(), json!(workflow.workflow_id));
            insert_optional(&mut fields, "inputData", workflow.input_data.clone());
            insert_optional(&mut fields, "initialState", workflow.initial_state.clone());
            insert_optional(
                &mut fields,
                "requestContext",
                workflow.request_context.clone(),
            );
            insert_optional(&mut fields, "resourceId", workflow.resource_id.clone());
            insert_optional(&mut fields, "lastRun", run.map(run_json));
        }
    }
    Value::Object(fields)
}

pub(super) fn if_active_json(value: &IfActive) -> Value {
    let mut fields = Map::new();
    insert_optional(
        &mut fields,
        "behavior",
        value.behavior.map(|behavior| behavior.as_str()),
    );
    insert_optional(
        &mut fields,
        "attributes",
        value.attributes.as_ref().map(|attributes| {
            Value::Object(
                attributes
                    .0
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            )
        }),
    );
    Value::Object(fields)
}

pub(super) fn if_idle_json(value: &IfIdle) -> Value {
    let mut fields = Map::new();
    insert_optional(
        &mut fields,
        "behavior",
        value.behavior.map(|behavior| behavior.as_str()),
    );
    insert_optional(
        &mut fields,
        "attributes",
        value.attributes.as_ref().map(|attributes| {
            Value::Object(
                attributes
                    .0
                    .iter()
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            )
        }),
    );
    insert_optional(&mut fields, "streamOptions", value.stream_options.clone());
    insert_optional(
        &mut fields,
        "requireClaimedOwner",
        value.require_claimed_owner,
    );
    Value::Object(fields)
}

pub(super) fn trigger_json(trigger: &HydratedTrigger) -> Value {
    let trigger = &trigger.trigger;
    let mut fields = Map::new();
    fields.insert("id".to_owned(), json!(trigger.id));
    fields.insert("scheduleId".to_owned(), json!(trigger.schedule_id));
    fields.insert(
        "runId".to_owned(),
        trigger.run_id.as_ref().map_or(Value::Null, |id| json!(id)),
    );
    fields.insert(
        "scheduledFireAt".to_owned(),
        json!(trigger.scheduled_fire_at),
    );
    fields.insert("actualFireAt".to_owned(), json!(trigger.actual_fire_at));
    fields.insert("outcome".to_owned(), json!(trigger.outcome.as_str()));
    insert_optional(&mut fields, "error", trigger.error.clone());
    insert_optional(
        &mut fields,
        "triggerKind",
        trigger.trigger_kind.map(|kind| kind.as_str()),
    );
    insert_optional(
        &mut fields,
        "parentTriggerId",
        trigger.parent_trigger_id.clone(),
    );
    insert_optional(&mut fields, "metadata", trigger.metadata.clone());
    Value::Object(fields)
}

pub(super) fn hydrated_trigger_json(trigger: &HydratedTrigger) -> Value {
    let mut value = trigger_json(trigger);
    if let (Some(fields), Some(run)) = (value.as_object_mut(), trigger.run.as_ref()) {
        fields.insert("run".to_owned(), run_json(run));
    }
    value
}

pub(super) fn json_response(value: Value) -> Result<Response, Response> {
    let bytes = serde_json::to_vec(&value)
        .map_err(|_| error_response(PortError::Internal("encoding failed".to_owned())))?;
    if bytes.len() > MAX_TASK_BYTES {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"error":"Background task response exceeds read budget"})),
        )
            .into_response());
    }
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        bytes,
    )
        .into_response())
}
