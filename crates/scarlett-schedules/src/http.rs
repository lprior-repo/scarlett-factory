use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::to_bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use std::str::FromStr;

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use crate::domain::{
    ActiveBehavior, AgentTarget, Attributes, IdleBehavior, IfActive, IfIdle, SignalType, Status,
    Target, TargetUpdate, Timing, WorkflowTarget,
};
use crate::ports::{
    CreateSchedule, PortError, Principal, PrincipalPort, ProjectResolver, ProjectScope,
    TaskDateColumn, UpdateSchedule,
};
use crate::service::ScheduleService;
use crate::tasks::BackgroundTaskService;

mod handlers;
mod json;

use handlers::{
    create_schedule, delete_schedule, get_schedule, get_task, list_schedules, list_tasks,
    list_triggers, pause_schedule, resume_schedule, resume_task, run_schedule, stream_tasks,
    update_schedule,
};

pub const BODY_LIMIT: usize = 4_718_592;
pub const MAX_TASK_ROWS: usize = 1_000;
pub const MAX_TASK_BYTES: usize = 4 * 1024 * 1024;
pub const READ_DEADLINE: Duration = Duration::from_secs(5);
type Request = axum::extract::Request;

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
        PortError::Capacity(message) => (StatusCode::TOO_MANY_REQUESTS, message),
        PortError::Unsupported(message) => (StatusCode::NOT_IMPLEMENTED, message),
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

fn prompt_field(
    fields: &Map<String, Value>,
    required: bool,
    issues: &mut Vec<Value>,
) -> Option<String> {
    let prompt = string_field(fields, "prompt", required, issues)?;
    if prompt.len() > 16 * 1024 {
        issues.push(issue(
            "prompt",
            "Expected a prompt of at most 16384 UTF-8 bytes",
        ));
    } else if prompt.trim().is_empty() {
        issues.push(issue("prompt", "Expected a nonempty prompt"));
    }
    Some(prompt)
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
    match value {
        Value::Number(number) => match number.as_i64() {
            Some(number) if number >= 0 => Some(Some(number)),
            Some(_) => {
                issues.push(issue(name, "Too small: expected number to be >=0"));
                None
            }
            None => {
                issues.push(issue(name, "Invalid input: expected int, received number"));
                None
            }
        },
        _ => {
            issues.push(expected(name, "number", Some(value)));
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

fn timing(
    fields: &Map<String, Value>,
    end_at: Option<i64>,
    issues: &mut Vec<Value>,
) -> Option<Timing> {
    let cron = string_field(fields, "cron", false, issues);
    let run_at = epoch_field(fields, "runAt", false, issues).flatten();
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
    const REPORT: &[&str] = &["id", "reportKind", "cron", "runAt", "endAt", "timezone", "metadata"];
    let agent = fields.contains_key("agentId");
    let workflow = fields.contains_key("workflowId");
    let report = fields.contains_key("reportKind");
    let mut issues = Vec::new();
    if usize::from(agent) + usize::from(workflow) + usize::from(report) != 1 {
        return Err(body_error(vec![issue("root", "Invalid input")]));
    }
    unknown_fields(&fields, if agent { AGENT } else if workflow { WORKFLOW } else { REPORT }, &mut issues);
    let id = string_field(&fields, "id", false, &mut issues);
    let end_at = epoch_field(&fields, "endAt", false, &mut issues).flatten();
    let cron_timing = timing(&fields, end_at, &mut issues);
    let timezone = string_field(&fields, "timezone", false, &mut issues);
    let metadata = value_field(&fields, "metadata", &mut issues);
    let resource_id = string_field(&fields, "resourceId", false, &mut issues);
    let target = if report {
        let kind = string_field(&fields, "reportKind", true, &mut issues).unwrap_or_default();
        if !matches!(kind.as_str(), "hourly" | "daily" | "weekly" | "monthly" | "quarterly") { issues.push(issue("reportKind", "Expected hourly, daily, weekly, monthly or quarterly")); }
        Target::Report(kind)
    } else if agent {
        let agent_id = string_field(&fields, "agentId", true, &mut issues).unwrap_or_default();
        if agent_id.is_empty() && fields.contains_key("agentId") {
            issues.push(issue(
                "agentId",
                "Too small: expected string to have >=1 characters",
            ));
        }
        let prompt = prompt_field(&fields, true, &mut issues).unwrap_or_default();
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
    let timezone = string_field(&fields, "timezone", false, &mut issues).map(Some);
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
        prompt: prompt_field(&fields, false, &mut issues),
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
