use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Path, State};
type Request = axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response, Sse};
use axum::routing::{get, post};
use std::str::FromStr;

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;

use crate::domain::{
    ActiveBehavior, AgentTarget, Attributes, BackgroundStatus, BackgroundTask, HydratedTrigger,
    IdleBehavior, IfActive, IfIdle, RunSummary, Schedule, SignalType, Status, Target, TargetUpdate,
    Timing, WorkflowTarget,
};
use crate::ports::{
    CreateSchedule, PortError, Principal, PrincipalPort, ProjectResolver, ProjectScope,
    ScheduleFilter, TaskDateColumn, TaskFilter, TaskStreamFilter, TriggerFilter, UpdateSchedule,
};
use crate::service::ScheduleService;
use crate::tasks::BackgroundTaskService;

pub const BODY_LIMIT: usize = 4_718_592;
pub const MAX_TASK_ROWS: usize = 1_000;
pub const MAX_TASK_BYTES: usize = 4 * 1024 * 1024;
pub const READ_DEADLINE: Duration = Duration::from_secs(5);
static READ_ADMISSION: Semaphore = Semaphore::const_new(2);

pub trait RequestPrincipal: Send + Sync {
    fn from_request(&self, request: &Request) -> Result<Principal, PortError>;
    fn requested_project(&self, request: &Request) -> Option<String>;
}

impl<T: PrincipalPort> RequestPrincipal for T {
    fn from_request(&self, request: &Request) -> Result<Principal, PortError> {
        T::from_request(request)
    }

    fn requested_project(&self, request: &Request) -> Option<String> {
        T::requested_project(request)
    }
}

#[derive(Clone)]
pub struct HttpState {
    pub schedules: Arc<ScheduleService>,
    pub background_tasks: Arc<BackgroundTaskService>,
    pub projects: Arc<dyn ProjectResolver>,
    pub principals: Arc<dyn RequestPrincipal>,
}

pub fn router(state: HttpState) -> Router {
    Router::new()
        .route("/api/background-tasks/stream", get(stream_tasks))
        .route("/api/background-tasks", get(list_tasks))
        .route("/api/background-tasks/{backgroundTaskId}", get(get_task))
        .route(
            "/api/background-tasks/{backgroundTaskId}/resume",
            post(resume_task),
        )
        .route("/api/schedules", get(list_schedules).post(create_schedule))
        .route(
            "/api/schedules/{scheduleId}",
            get(get_schedule)
                .patch(update_schedule)
                .delete(delete_schedule),
        )
        .route("/api/schedules/{scheduleId}/pause", post(pause_schedule))
        .route("/api/schedules/{scheduleId}/resume", post(resume_schedule))
        .route("/api/schedules/{scheduleId}/run", post(run_schedule))
        .route("/api/schedules/{scheduleId}/triggers", get(list_triggers))
        .with_state(state)
}

pub fn register_routes(state: HttpState) -> Router {
    router(state)
}

struct Context {
    principal: Principal,
    scope: ProjectScope,
}

impl HttpState {
    fn context_parts(&self, request: &Request) -> Result<(Principal, Option<String>), Response> {
        let principal = self
            .principals
            .from_request(request)
            .map_err(error_response)?;
        let requested = self.principals.requested_project(request);
        Ok((principal, requested))
    }

    fn context(
        &self,
        request: &Request,
    ) -> impl Future<Output = Result<Context, Response>> + Send + '_ {
        let parts = self.context_parts(request);
        let projects = Arc::clone(&self.projects);
        async move {
            let (principal, requested) = parts?;
            let scope = projects
                .resolve(&principal, requested.as_deref())
                .await
                .map_err(error_response)?;
            Ok(Context { principal, scope })
        }
    }
}

fn error_response(error: PortError) -> Response {
    let (status, message) = match error {
        PortError::Invalid(message) => (StatusCode::BAD_REQUEST, message),
        PortError::Forbidden(message) => (StatusCode::FORBIDDEN, message),
        PortError::NotFound(message) | PortError::TargetNotFound(message) => {
            (StatusCode::NOT_FOUND, message)
        }
        PortError::Conflict(message) => (StatusCode::CONFLICT, message),
        PortError::Internal(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal server error".to_owned(),
        ),
    };
    (status, axum::Json(json!({"error": message}))).into_response()
}

fn validation(context: &str, issues: Vec<Value>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({"error": format!("Invalid {context}"), "issues": issues})),
    )
        .into_response()
}

fn query_error(issues: Vec<Value>) -> Response {
    validation("query parameters", issues)
}

fn body_error(issues: Vec<Value>) -> Response {
    validation("request body", issues)
}

fn issue(field: &str, message: impl Into<String>) -> Value {
    json!({"field": field, "message": message.into()})
}

fn kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn expected(field: &str, wanted: &str, value: Option<&Value>) -> Value {
    issue(
        field,
        format!("Invalid input: expected {wanted}, received {}", kind(value)),
    )
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                output.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn query(request: &Request) -> BTreeMap<String, String> {
    form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

fn optional_string(fields: &BTreeMap<String, String>, name: &str) -> Option<String> {
    fields.get(name).cloned()
}

fn parse_enum<T>(
    fields: &BTreeMap<String, String>,
    name: &str,
    values: &[&str],
    parse: impl FnOnce(&str) -> Option<T>,
    issues: &mut Vec<Value>,
) -> Option<T> {
    let Some(value) = fields.get(name) else {
        return None;
    };
    if !values.contains(&value.as_str()) {
        let expected_values = values
            .iter()
            .map(|value| format!("\"{value}\""))
            .collect::<Vec<_>>()
            .join("|");
        issues.push(issue(
            name,
            format!("Invalid option: expected one of {expected_values}"),
        ));
        return None;
    }
    let parsed = parse(value);
    if parsed.is_none() {
        issues.push(issue(name, "Invalid input"));
    }
    parsed
}

fn parse_u32(
    fields: &BTreeMap<String, String>,
    name: &str,
    positive: bool,
    issues: &mut Vec<Value>,
) -> Option<u32> {
    let Some(value) = fields.get(name) else {
        return None;
    };
    let Ok(number) = value.parse::<f64>() else {
        issues.push(issue(name, "Invalid input: expected number, received NaN"));
        return None;
    };
    if !number.is_finite() {
        issues.push(issue(name, "Invalid input: expected number, received NaN"));
        return None;
    }
    if number.fract() != 0.0 || number < 0.0 || number > u32::MAX as f64 {
        issues.push(issue(name, "Invalid input: expected int, received number"));
        return None;
    }
    if positive && number == 0.0 {
        issues.push(issue(name, "Too small: expected number to be >0"));
        return None;
    }
    Some(number as u32)
}

fn parse_i64_query(
    fields: &BTreeMap<String, String>,
    name: &str,
    issues: &mut Vec<Value>,
) -> Option<i64> {
    let Some(value) = fields.get(name) else {
        return None;
    };
    let Ok(number) = value.parse::<f64>() else {
        issues.push(issue(name, "Invalid input: expected number, received NaN"));
        return None;
    };
    if !number.is_finite() || number.fract() != 0.0 || number < 0.0 || number > i64::MAX as f64 {
        issues.push(issue(name, "Invalid input: expected int, received number"));
        return None;
    }
    Some(number as i64)
}

fn parse_date(
    fields: &BTreeMap<String, String>,
    name: &str,
    issues: &mut Vec<Value>,
) -> Option<i64> {
    let Some(value) = fields.get(name) else {
        return None;
    };
    let parsed = value
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
        .map(|number| number as i64)
        .or_else(|| {
            Timestamp::from_str(value)
                .ok()
                .map(|date| date.as_millisecond())
        });
    if parsed.is_none() {
        issues.push(issue(name, "Invalid input: expected date, received Date"));
    }
    parsed
}

fn date_column(
    fields: &BTreeMap<String, String>,
    name: &str,
    issues: &mut Vec<Value>,
) -> Option<TaskDateColumn> {
    parse_enum(
        fields,
        name,
        &["createdAt", "startedAt", "suspendedAt", "completedAt"],
        |value| match value {
            "createdAt" => Some(TaskDateColumn::CreatedAt),
            "startedAt" => Some(TaskDateColumn::StartedAt),
            "suspendedAt" => Some(TaskDateColumn::SuspendedAt),
            "completedAt" => Some(TaskDateColumn::CompletedAt),
            _ => None,
        },
        issues,
    )
}

async fn body(request: Request) -> Result<Map<String, Value>, Response> {
    let bytes = to_bytes(request.into_body(), BODY_LIMIT)
        .await
        .map_err(|_| {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                axum::Json(json!({"error":"Request body too large"})),
            )
                .into_response()
        })?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| body_error(vec![issue("body", error.to_string())]))?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| body_error(vec![expected("root", "object", Some(&value))]))
}

fn string_field(
    fields: &Map<String, Value>,
    name: &str,
    required: bool,
    issues: &mut Vec<Value>,
) -> Option<String> {
    let value = fields.get(name);
    match value {
        None if !required => None,
        Some(Value::String(value)) => Some(value.clone()),
        _ => {
            issues.push(expected(name, "string", value));
            None
        }
    }
}

fn epoch_field(
    fields: &Map<String, Value>,
    name: &str,
    nullable: bool,
    issues: &mut Vec<Value>,
) -> Option<Option<i64>> {
    let value = fields.get(name)?;
    if nullable && value.is_null() {
        return Some(None);
    }
    match value.as_i64().filter(|number| *number >= 0) {
        Some(number) if value.as_f64().is_some_and(|float| float.fract() == 0.0) => {
            Some(Some(number))
        }
        Some(_) => None,
        None if value.as_f64().is_some_and(|float| float.fract() != 0.0) => {
            issues.push(issue(name, "Invalid input: expected int, received number"));
            None
        }
        None => {
            if value.as_i64().is_some_and(|number| number < 0) {
                issues.push(issue(name, "Too small: expected number to be >=0"));
            } else {
                issues.push(expected(name, "number", Some(value)));
            }
            None
        }
    }
}

fn value_field(fields: &Map<String, Value>, name: &str, issues: &mut Vec<Value>) -> Option<Value> {
    let value = fields.get(name)?;
    if !value.is_object() {
        issues.push(expected(name, "record", Some(value)));
        return None;
    }
    Some(value.clone())
}

fn unknown_fields(fields: &Map<String, Value>, allowed: &[&str], issues: &mut Vec<Value>) {
    let allowed: BTreeSet<&str> = allowed.iter().copied().collect();
    let unknown: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return;
    }
    let message = if unknown.len() == 1 {
        format!("Unrecognized key: \"{}\"", unknown[0])
    } else {
        format!(
            "Unrecognized keys: {}",
            unknown
                .iter()
                .map(|key| format!("\"{key}\""))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    issues.push(issue("root", message));
}

fn attributes(value: Option<Value>, field: &str, issues: &mut Vec<Value>) -> Option<Attributes> {
    let value = value?;
    let Some(object) = value.as_object() else {
        issues.push(expected(field, "record", Some(&value)));
        return None;
    };
    if object.values().any(|value| {
        !matches!(
            value,
            Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null
        )
    }) {
        issues.push(issue(field, "Invalid input"));
        return None;
    }
    Some(Attributes(
        object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    ))
}

fn if_active(value: Option<Value>, issues: &mut Vec<Value>) -> Option<IfActive> {
    let value = value?;
    let Some(object) = value.as_object() else {
        issues.push(expected("ifActive", "object", Some(&value)));
        return None;
    };
    let behavior = match object.get("behavior") {
        None => None,
        Some(Value::String(value)) => match ActiveBehavior::parse(value) {
            Some(behavior) => Some(behavior),
            None => {
                issues.push(issue(
                    "ifActive.behavior",
                    "Invalid option: expected one of \"deliver\"|\"persist\"|\"discard\"",
                ));
                None
            }
        },
        Some(value) => {
            issues.push(expected("ifActive.behavior", "string", Some(value)));
            None
        }
    };
    let attributes = attributes(
        object.get("attributes").cloned(),
        "ifActive.attributes",
        issues,
    );
    Some(IfActive {
        behavior,
        attributes,
    })
}

fn if_idle(value: Option<Value>, issues: &mut Vec<Value>) -> Option<IfIdle> {
    let value = value?;
    let Some(object) = value.as_object() else {
        issues.push(expected("ifIdle", "object", Some(&value)));
        return None;
    };
    let behavior = match object.get("behavior") {
        None => None,
        Some(Value::String(value)) => match IdleBehavior::parse(value) {
            Some(behavior) => Some(behavior),
            None => {
                issues.push(issue(
                    "ifIdle.behavior",
                    "Invalid option: expected one of \"wake\"|\"persist\"|\"discard\"",
                ));
                None
            }
        },
        Some(value) => {
            issues.push(expected("ifIdle.behavior", "string", Some(value)));
            None
        }
    };
    let attributes = attributes(
        object.get("attributes").cloned(),
        "ifIdle.attributes",
        issues,
    );
    let stream_options = object.get("streamOptions").cloned();
    if stream_options
        .as_ref()
        .is_some_and(|value| !value.is_object())
    {
        issues.push(expected(
            "ifIdle.streamOptions",
            "object",
            stream_options.as_ref(),
        ));
    }
    let require_claimed_owner = match object.get("requireClaimedOwner") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(value) => {
            issues.push(expected(
                "ifIdle.requireClaimedOwner",
                "boolean",
                Some(value),
            ));
            None
        }
    };
    Some(IfIdle {
        behavior,
        attributes,
        stream_options,
        require_claimed_owner,
    })
}

fn signal_type(value: Option<&Value>, field: &str, issues: &mut Vec<Value>) -> Option<SignalType> {
    match value {
        None => None,
        Some(Value::String(value)) => match SignalType::parse(value) {
            Some(kind) => Some(kind),
            None => {
                issues.push(issue(field, "Invalid option: expected one of \"user\"|\"state\"|\"reactive\"|\"notification\"|\"user-message\"|\"system-reminder\""));
                None
            }
        },
        Some(value) => {
            issues.push(expected(field, "string", Some(value)));
            None
        }
    }
}

fn timing(fields: &Map<String, Value>, issues: &mut Vec<Value>) -> Option<Timing> {
    let cron = string_field(fields, "cron", false, issues);
    let run_at = epoch_field(fields, "runAt", false, issues).flatten();
    let end_at = epoch_field(fields, "endAt", false, issues).flatten();
    let has_cron = cron.as_deref().is_some_and(|cron| !cron.is_empty());
    if has_cron == run_at.is_some() {
        issues.push(issue("cron", "Provide exactly one of `cron` or `runAt`"));
    }
    if end_at.is_some() && !has_cron {
        issues.push(issue("endAt", "`endAt` is only supported with `cron`"));
    }
    match (cron.filter(|cron| !cron.is_empty()), run_at) {
        (Some(cron), None) => Some(Timing::Cron(cron)),
        (None, Some(run_at)) => Some(Timing::RunAt(run_at)),
        _ => None,
    }
}

fn create_body(fields: Map<String, Value>) -> Result<CreateSchedule, Response> {
    const COMMON: &[&str] = &[
        "id",
        "cron",
        "runAt",
        "endAt",
        "timezone",
        "resourceId",
        "metadata",
    ];
    const AGENT: &[&str] = &[
        "id",
        "agentId",
        "cron",
        "runAt",
        "endAt",
        "timezone",
        "prompt",
        "name",
        "threadId",
        "resourceId",
        "signalType",
        "tagName",
        "attributes",
        "ifActive",
        "ifIdle",
        "providerOptions",
        "metadata",
    ];
    const WORKFLOW: &[&str] = &[
        "id",
        "workflowId",
        "cron",
        "runAt",
        "endAt",
        "timezone",
        "inputData",
        "initialState",
        "requestContext",
        "resourceId",
        "metadata",
    ];
    let agent = fields.contains_key("agentId") && !fields.contains_key("workflowId");
    let workflow = fields.contains_key("workflowId") && !fields.contains_key("agentId");
    let mut issues = Vec::new();
    if !agent && !workflow {
        return Err(body_error(vec![issue("root", "Invalid input")]));
    }
    unknown_fields(&fields, if agent { AGENT } else { WORKFLOW }, &mut issues);
    let _ = COMMON;
    let id = string_field(&fields, "id", false, &mut issues);
    let cron_timing = timing(&fields, &mut issues);
    let end_at = epoch_field(&fields, "endAt", false, &mut issues).flatten();
    let timezone = string_field(&fields, "timezone", false, &mut issues);
    let metadata = value_field(&fields, "metadata", &mut issues);
    let resource_id = string_field(&fields, "resourceId", false, &mut issues);
    let target = if agent {
        let agent_id = string_field(&fields, "agentId", true, &mut issues).unwrap_or_default();
        if agent_id.is_empty() && fields.contains_key("agentId") {
            issues.push(issue(
                "agentId",
                "Too small: expected string to have >=1 characters",
            ));
        }
        let prompt = string_field(&fields, "prompt", true, &mut issues).unwrap_or_default();
        Target::Agent(AgentTarget {
            agent_id,
            prompt,
            name: string_field(&fields, "name", false, &mut issues),
            thread_id: string_field(&fields, "threadId", false, &mut issues),
            resource_id,
            signal_type: signal_type(fields.get("signalType"), "signalType", &mut issues),
            tag_name: string_field(&fields, "tagName", false, &mut issues),
            attributes: attributes(fields.get("attributes").cloned(), "attributes", &mut issues),
            if_active: if_active(fields.get("ifActive").cloned(), &mut issues),
            if_idle: if_idle(fields.get("ifIdle").cloned(), &mut issues),
            provider_options: value_field(&fields, "providerOptions", &mut issues),
        })
    } else {
        let workflow_id =
            string_field(&fields, "workflowId", true, &mut issues).unwrap_or_default();
        if workflow_id.is_empty() && fields.contains_key("workflowId") {
            issues.push(issue(
                "workflowId",
                "Too small: expected string to have >=1 characters",
            ));
        }
        Target::Workflow(WorkflowTarget {
            workflow_id,
            input_data: fields.get("inputData").cloned(),
            initial_state: fields.get("initialState").cloned(),
            request_context: value_field(&fields, "requestContext", &mut issues),
            resource_id,
        })
    };
    if !issues.is_empty() {
        return Err(body_error(issues));
    }
    let Some(timing) = cron_timing else {
        return Err(body_error(vec![issue(
            "cron",
            "Provide exactly one of `cron` or `runAt`",
        )]));
    };
    Ok(CreateSchedule {
        id,
        target,
        timing,
        end_at,
        timezone,
        metadata,
    })
}

fn update_body(fields: Map<String, Value>) -> Result<UpdateSchedule, Response> {
    let mut issues = Vec::new();
    let cron = string_field(&fields, "cron", false, &mut issues);
    if cron.as_deref() == Some("") {
        issues.push(issue(
            "cron",
            "Too small: expected string to have >=1 characters",
        ));
    }
    let run_at = epoch_field(&fields, "runAt", false, &mut issues).flatten();
    let end_at = epoch_field(&fields, "endAt", true, &mut issues);
    let timezone = match fields.get("timezone") {
        None => None,
        Some(Value::String(value)) => Some(Some(value.clone())),
        Some(Value::Null) => Some(None),
        Some(value) => {
            issues.push(expected("timezone", "string", Some(value)));
            None
        }
    };
    let status = match fields.get("status") {
        None => None,
        Some(Value::String(value)) if value != "completed" => match Status::parse(value) {
            Some(status) => Some(status),
            None => {
                issues.push(issue(
                    "status",
                    "Invalid option: expected one of \"active\"|\"paused\"",
                ));
                None
            }
        },
        Some(Value::String(_)) => {
            issues.push(issue(
                "status",
                "Invalid option: expected one of \"active\"|\"paused\"",
            ));
            None
        }
        Some(value) => {
            issues.push(expected("status", "string", Some(value)));
            None
        }
    };
    let metadata = value_field(&fields, "metadata", &mut issues);
    let target = TargetUpdate {
        prompt: string_field(&fields, "prompt", false, &mut issues),
        name: fields
            .get("name")
            .map(|_| string_field(&fields, "name", false, &mut issues)),
        signal_type: signal_type(fields.get("signalType"), "signalType", &mut issues),
        tag_name: fields
            .get("tagName")
            .map(|_| string_field(&fields, "tagName", false, &mut issues)),
        attributes: attributes(fields.get("attributes").cloned(), "attributes", &mut issues),
        if_active: if_active(fields.get("ifActive").cloned(), &mut issues),
        if_idle: if_idle(fields.get("ifIdle").cloned(), &mut issues),
        provider_options: value_field(&fields, "providerOptions", &mut issues),
        input_data: fields.get("inputData").cloned(),
        initial_state: fields.get("initialState").cloned(),
        request_context: value_field(&fields, "requestContext", &mut issues),
        resource_id: fields
            .get("resourceId")
            .map(|_| string_field(&fields, "resourceId", false, &mut issues)),
        thread_id: None,
    };
    if !issues.is_empty() {
        return Err(body_error(issues));
    }
    Ok(UpdateSchedule {
        cron,
        run_at,
        end_at,
        timezone,
        status,
        metadata,
        target: Some(target),
    })
}

fn iso(milliseconds: i64) -> String {
    Timestamp::from_millisecond(milliseconds).map_or_else(
        |_| "1970-01-01T00:00:00.000Z".to_owned(),
        |date| date.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    )
}

fn insert_optional(fields: &mut Map<String, Value>, name: &str, value: Option<impl Into<Value>>) {
    if let Some(value) = value {
        fields.insert(name.to_owned(), value.into());
    }
}

fn task_json(task: &BackgroundTask) -> Value {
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

fn run_json(run: &RunSummary) -> Value {
    let mut fields = Map::new();
    fields.insert("status".to_owned(), json!(run.status));
    insert_optional(&mut fields, "startedAt", run.started_at);
    insert_optional(&mut fields, "completedAt", run.completed_at);
    insert_optional(&mut fields, "durationMs", run.duration_ms);
    insert_optional(&mut fields, "error", run.error.clone());
    Value::Object(fields)
}

fn schedule_json(schedule: &Schedule, run: Option<&RunSummary>) -> Value {
    let mut fields = Map::new();
    fields.insert("id".to_owned(), json!(schedule.id));
    fields.insert("status".to_owned(), json!(schedule.status.as_str()));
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

fn if_active_json(value: &IfActive) -> Value {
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

fn if_idle_json(value: &IfIdle) -> Value {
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

fn trigger_json(trigger: &HydratedTrigger) -> Value {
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

fn hydrated_trigger_json(trigger: &HydratedTrigger) -> Value {
    let mut value = trigger_json(trigger);
    if let (Some(fields), Some(run)) = (value.as_object_mut(), trigger.run.as_ref()) {
        fields.insert("run".to_owned(), run_json(run));
    }
    value
}

fn json_response(value: Value) -> Result<Response, Response> {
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

async fn admitted<T>(future: impl Future<Output = Result<T, PortError>>) -> Result<T, Response> {
    let _permit = READ_ADMISSION.try_acquire().map_err(|_| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"error":"Background task reads are busy"})),
        )
            .into_response()
    })?;
    tokio::time::timeout(READ_DEADLINE, future)
        .await
        .map_err(|_| {
            (
                StatusCode::GATEWAY_TIMEOUT,
                axum::Json(json!({"error":"Background task read timed out"})),
            )
                .into_response()
        })?
        .map_err(error_response)
}

#[axum::debug_handler]
async fn stream_tasks(State(state): State<HttpState>, request: Request) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let fields = query(&request);
    let filter = TaskStreamFilter {
        task_id: optional_string(&fields, "taskId"),
        agent_id: optional_string(&fields, "agentId"),
        run_id: optional_string(&fields, "runId"),
        thread_id: optional_string(&fields, "threadId"),
        resource_id: optional_string(&fields, "resourceId"),
        all_resources: false,
    };
    let stream = match state
        .background_tasks
        .stream(&context.principal, &context.scope, filter)
        .await
    {
        Ok(stream) => stream,
        Err(error) => return error_response(error),
    };
    Sse::new(stream).into_response()
}

async fn list_tasks(State(state): State<HttpState>, request: Request) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let fields = query(&request);
    let mut issues = Vec::new();
    let status = parse_enum(
        &fields,
        "status",
        &BackgroundStatus::ALL.map(|status| status.as_str()),
        BackgroundStatus::parse,
        &mut issues,
    );
    let filter = TaskFilter {
        task_id: None,
        agent_id: optional_string(&fields, "agentId"),
        status,
        run_id: optional_string(&fields, "runId"),
        thread_id: optional_string(&fields, "threadId"),
        resource_id: optional_string(&fields, "resourceId"),
        tool_name: optional_string(&fields, "toolName"),
        tool_call_id: optional_string(&fields, "toolCallId"),
        from_date: parse_date(&fields, "fromDate", &mut issues),
        to_date: parse_date(&fields, "toDate", &mut issues),
        date_filter_by: date_column(&fields, "dateFilterBy", &mut issues).unwrap_or_default(),
        order_by: date_column(&fields, "orderBy", &mut issues).unwrap_or_default(),
        descending: match fields.get("orderDirection").map(String::as_str) {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(_) => {
                issues.push(issue(
                    "orderDirection",
                    "Invalid option: expected one of \"asc\"|\"desc\"",
                ));
                false
            }
        },
        page: parse_u32(&fields, "page", false, &mut issues),
        per_page: parse_u32(&fields, "perPage", false, &mut issues),
    };
    if !issues.is_empty() {
        return query_error(issues);
    }
    let page = match admitted(state.background_tasks.list(
        &context.principal,
        &context.scope,
        filter,
    ))
    .await
    {
        Ok(page) => page,
        Err(response) => return response,
    };
    if page.tasks.len() > MAX_TASK_ROWS {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"error":"Background task response exceeds read budget"})),
        )
            .into_response();
    }
    match json_response(
        json!({"tasks": page.tasks.iter().map(task_json).collect::<Vec<_>>(), "total": page.total}),
    ) {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn get_task(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = id;
    let task = match admitted(
        state
            .background_tasks
            .get(&context.principal, &context.scope, &id),
    )
    .await
    {
        Ok(task) => task,
        Err(response) => return response,
    };
    match json_response(task_json(&task)) {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn resume_task(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = id;
    let fields = match body(request).await {
        Ok(fields) => fields,
        Err(response) => return response,
    };
    let mut issues = Vec::new();
    if !fields.contains_key("resumeData") {
        issues.push(issue(
            "resumeData",
            "Invalid input: expected nonoptional, received undefined",
        ));
    }
    let suspended_at = match fields.get("suspendedAt") {
        None => None,
        Some(Value::Number(number)) => match number.as_i64().filter(|value| *value >= 0) {
            Some(value) => Some(value),
            None => {
                issues.push(issue("suspendedAt", "Invalid input"));
                None
            }
        },
        Some(Value::String(value)) => match Timestamp::from_str(value) {
            Ok(value) => Some(value.as_millisecond()),
            Err(_) => {
                issues.push(issue("suspendedAt", "Invalid ISO datetime"));
                None
            }
        },
        Some(_) => {
            issues.push(issue("suspendedAt", "Invalid input"));
            None
        }
    };
    if !issues.is_empty() {
        return body_error(issues);
    }
    let resume_data = fields.get("resumeData").cloned().unwrap_or(Value::Null);
    let task = match state
        .background_tasks
        .resume(
            &context.principal,
            &context.scope,
            &id,
            resume_data,
            suspended_at,
        )
        .await
    {
        Ok(task) => task,
        Err(error) => return error_response(error),
    };
    match json_response(task_json(&task)) {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn list_schedules(State(state): State<HttpState>, request: Request) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let fields = query(&request);
    let mut issues = Vec::new();
    let filter = ScheduleFilter {
        agent_id: optional_string(&fields, "agentId"),
        workflow_id: optional_string(&fields, "workflowId"),
        status: parse_enum(
            &fields,
            "status",
            &["active", "paused", "completed"],
            Status::parse,
            &mut issues,
        ),
        thread_id: optional_string(&fields, "threadId"),
        resource_id: optional_string(&fields, "resourceId"),
        name: optional_string(&fields, "name"),
    };
    if !issues.is_empty() {
        return query_error(issues);
    }
    match state.schedules.list(&context.principal, &context.scope, &filter).await {
        Ok(schedules) => axum::Json(json!({"schedules": schedules.iter().map(|(schedule, run)| schedule_json(schedule, run.as_ref())).collect::<Vec<_>>()})).into_response(),
        Err(error) => error_response(error),
    }
}

async fn get_schedule(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = id;
    match state
        .schedules
        .get(&context.principal, &context.scope, &id)
        .await
    {
        Ok((schedule, run)) => axum::Json(schedule_json(&schedule, run.as_ref())).into_response(),
        Err(error) => error_response(error),
    }
}

async fn create_schedule(State(state): State<HttpState>, request: Request) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let fields = match body(request).await {
        Ok(fields) => fields,
        Err(response) => return response,
    };
    let create = match create_body(fields) {
        Ok(create) => create,
        Err(response) => return response,
    };
    match state
        .schedules
        .create(&context.principal, &context.scope, create)
        .await
    {
        Ok(schedule) => axum::Json(schedule_json(&schedule, None)).into_response(),
        Err(error) => error_response(error),
    }
}

async fn update_schedule(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = id;
    let fields = match body(request).await {
        Ok(fields) => fields,
        Err(response) => return response,
    };
    let update = match update_body(fields) {
        Ok(update) => update,
        Err(response) => return response,
    };
    match state
        .schedules
        .update(&context.principal, &context.scope, &id, update)
        .await
    {
        Ok(schedule) => axum::Json(schedule_json(&schedule, None)).into_response(),
        Err(error) => error_response(error),
    }
}

async fn delete_schedule(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = id;
    match state
        .schedules
        .delete(&context.principal, &context.scope, &id)
        .await
    {
        Ok(()) => axum::Json(json!({"message":"Schedule deleted"})).into_response(),
        Err(error) => error_response(error),
    }
}

async fn pause_schedule(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    schedule_action(state, id, request, ScheduleAction::Pause).await
}

async fn resume_schedule(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    schedule_action(state, id, request, ScheduleAction::Resume).await
}

enum ScheduleAction {
    Pause,
    Resume,
}

async fn schedule_action(
    state: HttpState,
    id: String,
    request: Request,
    action: ScheduleAction,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let result = match action {
        ScheduleAction::Pause => {
            state
                .schedules
                .pause(&context.principal, &context.scope, &id)
                .await
        }
        ScheduleAction::Resume => {
            state
                .schedules
                .resume(&context.principal, &context.scope, &id)
                .await
        }
    };
    match result {
        Ok((schedule, run)) => axum::Json(schedule_json(&schedule, run.as_ref())).into_response(),
        Err(error) => error_response(error),
    }
}

async fn run_schedule(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = percent_decode(&id);
    match state.schedules.run(&context.principal, &context.scope, &id).await {
        Ok(fire) => axum::Json(json!({"scheduleId":fire.schedule_id,"claimId":fire.claim_id,"scheduledFireAt":fire.scheduled_fire_at})).into_response(),
        Err(error) => error_response(error),
    }
}

async fn list_triggers(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let id = id;
    let fields = query(&request);
    let mut issues = Vec::new();
    let filter = TriggerFilter {
        limit: parse_u32(&fields, "limit", true, &mut issues),
        from_actual_fire_at: parse_i64_query(&fields, "fromActualFireAt", &mut issues),
        to_actual_fire_at: parse_i64_query(&fields, "toActualFireAt", &mut issues),
    };
    if !issues.is_empty() {
        return query_error(issues);
    }
    match state
        .schedules
        .triggers(&context.principal, &context.scope, &id, &filter)
        .await
    {
        Ok(triggers) => axum::Json(
            json!({"triggers":triggers.iter().map(hydrated_trigger_json).collect::<Vec<_>>()}),
        )
        .into_response(),
        Err(error) => error_response(error),
    }
}
