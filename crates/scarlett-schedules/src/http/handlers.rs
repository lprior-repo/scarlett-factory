use std::future::Future;

use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response, Sse};
use jiff::Timestamp;
use serde_json::{Value, json};
use std::str::FromStr;
use tokio::sync::Semaphore;

use super::json::*;
use super::*;
use crate::domain::{BackgroundStatus, Status};
use crate::ports::{MAX_SCHEDULE_PAGE, ScheduleCursor, ScheduleFilter, TaskFilter, TaskStreamFilter, TriggerFilter};

static READ_ADMISSION: Semaphore = Semaphore::const_new(2);

#[derive(serde::Deserialize)]
pub(super) struct TaskPath {
    #[serde(rename = "backgroundTaskId")]
    id: String,
}

#[derive(serde::Deserialize)]
pub(super) struct SchedulePath {
    #[serde(rename = "scheduleId")]
    id: String,
}

pub(super) async fn admitted<T>(
    future: impl Future<Output = Result<T, PortError>>,
) -> Result<T, Response> {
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

pub(super) async fn stream_tasks(State(state): State<HttpState>, request: Request) -> Response {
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

pub(super) async fn list_tasks(State(state): State<HttpState>, request: Request) -> Response {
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

pub(super) async fn get_task(
    State(state): State<HttpState>,
    Path(TaskPath { id }): Path<TaskPath>,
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

pub(super) async fn resume_task(
    State(state): State<HttpState>,
    Path(TaskPath { id }): Path<TaskPath>,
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

pub(super) async fn list_schedules(State(state): State<HttpState>, request: Request) -> Response {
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
        limit: parse_u32(&fields, "limit", true, &mut issues),
        cursor: fields.get("cursor").and_then(|value| parse_schedule_cursor(value, &mut issues)),
    };
    if filter.limit.is_some_and(|limit| limit > MAX_SCHEDULE_PAGE) {
        issues.push(issue("limit", &format!("Too big: expected number to be <= {MAX_SCHEDULE_PAGE}")));
    }
    if !issues.is_empty() {
        return query_error(issues);
    }
    match state.schedules.list(&context.principal, &context.scope, &filter).await {
        Ok(page) => {
            let schedules = page.schedules.iter().map(|(schedule, run)| schedule_json(schedule, run.as_ref())).collect::<Vec<_>>();
            let mut response = axum::Json(json!({"schedules": schedules})).into_response();
            if let Some(cursor) = page.next_cursor {
                let mut id = form_urlencoded::Serializer::new(String::new());
                id.append_pair("id", &cursor.id);
                let id = id.finish();
                let encoded = format!("{}.{id}", cursor.created_at);
                let Ok(value) = HeaderValue::from_str(&encoded) else {
                    return error_response(PortError::Internal("Invalid schedule cursor header".to_owned()));
                };
                response.headers_mut().insert("x-next-cursor", value);
            }
            response
        }
        Err(error) => error_response(error),
    }
}

fn parse_schedule_cursor(value: &str, issues: &mut Vec<Value>) -> Option<ScheduleCursor> {
    if let Some((created_at, id)) = value.split_once('.')
        && let Ok(created_at) = created_at.parse()
    {
        let mut fields = form_urlencoded::parse(id.as_bytes());
        if let Some((name, id)) = fields.next()
            && name == "id" && !id.is_empty() && !id.contains('\0') && fields.next().is_none()
        {
            return Some(ScheduleCursor { created_at, id: id.into_owned() });
        }
    }
    issues.push(issue("cursor", "Invalid schedule cursor"));
    None
}

pub(super) async fn get_schedule(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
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

pub(super) async fn create_schedule(State(state): State<HttpState>, request: Request) -> Response {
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

pub(super) async fn update_schedule(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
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

pub(super) async fn delete_schedule(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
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

pub(super) async fn pause_schedule(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
    request: Request,
) -> Response {
    schedule_action(state, id, request, ScheduleAction::Pause).await
}

pub(super) async fn resume_schedule(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
    request: Request,
) -> Response {
    schedule_action(state, id, request, ScheduleAction::Resume).await
}

pub(super) enum ScheduleAction {
    Pause,
    Resume,
}

pub(super) async fn schedule_action(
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

pub(super) async fn run_schedule(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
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

pub(super) async fn list_triggers(
    State(state): State<HttpState>,
    Path(SchedulePath { id }): Path<SchedulePath>,
    request: Request,
) -> Response {
    let context = match state.context(&request).await {
        Ok(context) => context,
        Err(response) => return response,
    };
    let schedule = match state.schedules.trigger_schedule(&context.principal, &context.scope, &id).await {
        Ok(schedule) => schedule,
        Err(error) => return error_response(error),
    };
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
        .triggers_for_schedule(&context.scope, &schedule, &filter)
        .await
    {
        Ok(triggers) => axum::Json(
            json!({"triggers":triggers.iter().map(hydrated_trigger_json).collect::<Vec<_>>()}),
        )
        .into_response(),
        Err(error) => error_response(error),
    }
}
