//! Native Mastra workflow catalog and storage-backed run routes.
//!
//! Installed route handlers: `@mastra/deployer/node_modules/@mastra/server/dist/workflows-BgvRRJka.js:141-255,257-419`;
//! workflow response schemas and query validation: `workflows-DTxiWG6x.js:63-111,185-232`.
//! The shipped PG adapter stores v1 workflow runs in `mastra_workflow_snapshot`
//! (`@mastra/core/dist/storage/constants.d.ts:2`; schema in
//! `@mastra/core/dist/constants-CFWgIaqA.js:3866-3877`).

use axum::{
    Extension,
    body::to_bytes,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use dev::workflow::message_list::MessageListSnapshot;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};

static EPHEMERAL_RUNS: LazyLock<Mutex<BTreeSet<(String, String)>>> =
    LazyLock::new(|| Mutex::new(BTreeSet::new()));

fn ephemeral_runs() -> &'static Mutex<BTreeSet<(String, String)>> {
    &EPHEMERAL_RUNS
}

fn ephemeral_run_exists(workflow_id: &str, run_id: &str) -> bool {
    ephemeral_runs()
        .lock()
        .is_ok_and(|runs| runs.contains(&(workflow_id.to_owned(), run_id.to_owned())))
}

fn forget_ephemeral_run(workflow_id: &str, run_id: &str) -> bool {
    ephemeral_runs()
        .lock()
        .is_ok_and(|mut runs| runs.remove(&(workflow_id.to_owned(), run_id.to_owned())))
}

/// Storage-backed existence check shared with the agent-builder run routes
/// (`agent-builder-BzgkZkc7.js:144-163` delegates to the workflow run handler).
pub(crate) async fn run_exists(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    Ok(stored_run_exists(pool, workflow_id, run_id).await?
        || ephemeral_run_exists(workflow_id, run_id))
}

/// Snapshot-only existence: a run a stream created but did not persist (a failed processor run)
/// is not visible to `observe`, as the original answers 404 for it.
async fn stored_run_exists(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await
}

use super::factory_mastra_api_workflow_resume;
use super::factory_mastra_api_workflow_stream;
use super::{
    Original, ProjectReads, factory_catalog_routes, factory_health, local_auth_host, native_json,
    original,
};

const WORKFLOWS: &str = include_str!("factory-mastra-api-workflows.json");

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunQuery {
    partial: Option<String>,
    page: Option<String>,
    per_page: Option<String>,
    limit: Option<String>,
    offset: Option<String>,
    from_date: Option<String>,
    to_date: Option<String>,
    resource_id: Option<String>,
    status: Option<String>,
    summary: Option<String>,
    fields: Option<String>,
    run_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct StoredRun {
    workflow_name: String,
    run_id: String,
    resource_id: Option<String>,
    snapshot: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn workflow_map() -> Result<Value, serde_json::Error> {
    serde_json::from_str(WORKFLOWS)
}

/// getWorkflowById over the native workflow registry (resolveTarget, manager-BUIpgltB.js L58).
pub(super) fn workflow_is_registered(workflow_id: &str) -> bool {
    workflow_map().is_ok_and(|map| map.get(workflow_id).is_some())
}

fn iso_time(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

fn invalid_query(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
        headers,
    )
}
fn invalid_body(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

/// Validates a time-travel body: a JSON object whose `step` is a string or a string list.
fn time_travel_body(bytes: &[u8], is_json: bool, headers: &HeaderMap) -> Result<Value, Response> {
    let body = if is_json {
        serde_json::from_slice::<Value>(bytes).ok()
    } else {
        None
    };
    let Some(body) = body.filter(Value::is_object) else {
        return Err(invalid_body(
            "root",
            "Invalid input: expected object, received undefined",
            headers,
        ));
    };
    let valid_step = body.get("step").is_some_and(|step| {
        step.is_string()
            || step
                .as_array()
                .is_some_and(|steps| steps.iter().all(Value::is_string))
    });
    if !valid_step {
        return Err(invalid_body("step", "Invalid input", headers));
    }
    Ok(body)
}

async fn snapshot_for(pool: &PgPool, workflow_id: &str, run_id: &str) -> Option<Value> {
    sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    factory_health::add_cors(headers, response.headers_mut());
    response
}

fn partial_workflow(info: &Value) -> Value {
    let mut partial = Map::new();
    [
        "name",
        "description",
        "metadata",
        "stepGraph",
        "options",
        "origin",
    ]
    .into_iter()
    .filter_map(|key| info.get(key).map(|value| (key.to_owned(), value.clone())))
    .for_each(|(key, value)| {
        partial.insert(key, value);
    });
    partial.insert(
        "stepCount".to_owned(),
        json!(
            info.get("steps")
                .and_then(Value::as_object)
                .map_or(0, Map::len)
        ),
    );
    partial.insert("steps".to_owned(), json!({}));
    partial.insert("allSteps".to_owned(), json!({}));
    Value::Object(partial)
}

fn parse_uint(value: Option<&str>) -> Result<Option<i64>, &'static str> {
    value.map_or(Ok(None), |value| {
        let number = value
            .parse::<f64>()
            .map_err(|_| "Invalid input: expected number, received NaN")?;
        if number < 0.0 {
            return Err("Too small: expected number to be >=0");
        }
        if !number.is_finite() {
            return Err("Invalid input: expected number, received Infinity");
        }
        if number.fract() != 0.0 {
            return Err("Invalid input: expected int, received float");
        }
        Ok(Some(number as i64))
    })
}

fn parse_date(value: Option<&str>) -> Result<Option<DateTime<Utc>>, &'static str> {
    let Some(value) = value else {
        return Ok(None);
    };
    if let Ok(date) = DateTime::parse_from_rfc3339(value) {
        return Ok(Some(date.with_timezone(&Utc)));
    }
    let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| "Invalid date")?;
    let time = date.and_hms_opt(0, 0, 0).ok_or("Invalid date")?;
    Ok(Some(time.and_utc()))
}

fn push_filters<'a>(
    query: &mut QueryBuilder<'a, Postgres>,
    workflow_id: &'a str,
    params: &'a RunQuery,
) -> Result<(), &'static str> {
    query.push(" WHERE workflow_name = ").push_bind(workflow_id);
    if let Some(date) = parse_date(params.from_date.as_deref())? {
        query
            .push(" AND \"createdAt\" >= ")
            .push_bind(date.naive_utc());
    }
    if let Some(date) = parse_date(params.to_date.as_deref())? {
        query
            .push(" AND \"createdAt\" <= ")
            .push_bind(date.naive_utc());
    }
    if let Some(resource_id) = params.resource_id.as_deref() {
        query.push(" AND \"resourceId\" = ").push_bind(resource_id);
    }
    if let Some(status) = params.status.as_deref() {
        query
            .push(" AND snapshot ->> 'status' = ")
            .push_bind(status);
    }
    Ok(())
}

fn filtered_runs<'a>(
    workflow_id: &'a str,
    params: &'a RunQuery,
) -> Result<QueryBuilder<'a, Postgres>, &'static str> {
    let mut query = QueryBuilder::new(
        "SELECT workflow_name, run_id, \"resourceId\" AS resource_id, snapshot, \"createdAtZ\" AS created_at, \"updatedAtZ\" AS updated_at FROM mastra_workflow_snapshot",
    );
    push_filters(&mut query, workflow_id, params)?;
    query.push(" ORDER BY \"createdAt\" DESC");
    Ok(query)
}

fn count_runs<'a>(
    workflow_id: &'a str,
    params: &'a RunQuery,
) -> Result<QueryBuilder<'a, Postgres>, &'static str> {
    let mut query = QueryBuilder::new("SELECT COUNT(*) FROM mastra_workflow_snapshot");
    push_filters(&mut query, workflow_id, params)?;
    Ok(query)
}

async fn list_runs(
    pool: &PgPool,
    workflow_id: &str,
    params: &RunQuery,
    headers: &HeaderMap,
) -> Response {
    let page = match parse_uint(params.page.as_deref()) {
        Ok(page) => page,
        Err(message) => return invalid_query("page", message, headers),
    };
    let mut per_page = match parse_uint(params.per_page.as_deref()) {
        Ok(per_page) => per_page,
        Err(message) => return invalid_query("perPage", message, headers),
    };
    if per_page.is_none() {
        per_page = match parse_uint(params.limit.as_deref()) {
            Ok(limit) => limit,
            Err(message) => return invalid_query("limit", message, headers),
        };
    }
    if per_page == Some(0) {
        return error(
            StatusCode::BAD_REQUEST,
            "perPage must be a positive integer",
            headers,
        );
    }
    let offset = if let Some(page) = page {
        per_page.map(|per_page| page.saturating_mul(per_page))
    } else {
        match parse_uint(params.offset.as_deref()) {
            Ok(offset) => offset,
            Err(message) => return invalid_query("offset", message, headers),
        }
    };
    if parse_date(params.from_date.as_deref()).is_err() {
        return invalid_query(
            "fromDate",
            "Invalid input: expected date, received Date",
            headers,
        );
    }
    if parse_date(params.to_date.as_deref()).is_err() {
        return invalid_query(
            "toDate",
            "Invalid input: expected date, received Date",
            headers,
        );
    }
    let mut query = match filtered_runs(workflow_id, params) {
        Ok(query) => query,
        Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid date", headers),
    };
    if let (Some(limit), Some(offset)) = (per_page, offset) {
        query
            .push(" LIMIT ")
            .push_bind(limit)
            .push(" OFFSET ")
            .push_bind(offset);
    }
    let runs = match query.build_query_as::<StoredRun>().fetch_all(pool).await {
        Ok(runs) => runs,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error getting workflow runs",
                headers,
            );
        }
    };
    let paginated = per_page.is_some() && offset.is_some();
    let total = if paginated {
        match count_runs(workflow_id, params) {
            Ok(mut query) => match query.build_query_scalar::<i64>().fetch_one(pool).await {
                Ok(total) => total,
                Err(_) => {
                    return error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error getting workflow runs",
                        headers,
                    );
                }
            },
            Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid date", headers),
        }
    } else {
        runs.len() as i64
    };
    let summary = params.summary.as_deref() == Some("true");
    let body_runs = runs
        .into_iter()
        .map(|run| {
            let snapshot = if summary {
                json!({
                    "status": run.snapshot.get("status"),
                    "timestamp": run.snapshot.get("timestamp")
                })
            } else {
                run.snapshot
            };
            json!({
                "workflowName":run.workflow_name,
                "runId":run.run_id,
                "snapshot":snapshot,
                "resourceId":run.resource_id,
                "createdAt":iso_time(run.created_at),
                "updatedAt":iso_time(run.updated_at)
            })
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"runs":body_runs,"total":total}),
        headers,
    )
}

fn run_result_value(run: StoredRun, fields: Option<&str>) -> Value {
    let snapshot = run.snapshot;
    let fields = fields.map(|fields| fields.split(',').map(str::trim).collect::<BTreeSet<_>>());
    let include = |field: &str| {
        fields
            .as_ref()
            .is_none_or(|fields| fields.is_empty() || fields.contains(field))
    };
    let context = snapshot.get("context").and_then(Value::as_object);
    let steps = context
        .map(|context| {
            context
                .iter()
                .filter(|(key, _)| *key != "input" && *key != "__state")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<Map<String, Value>>()
        })
        .unwrap_or_default();
    let initial_state = snapshot
        .get("value")
        .filter(|value| value.as_object().is_some_and(|object| !object.is_empty()));
    let mut result = Map::new();
    result.insert("runId".to_owned(), json!(run.run_id));
    result.insert("workflowName".to_owned(), json!(run.workflow_name));
    result.insert("resourceId".to_owned(), json!(run.resource_id));
    result.insert("createdAt".to_owned(), json!(iso_time(run.created_at)));
    result.insert("updatedAt".to_owned(), json!(iso_time(run.updated_at)));
    if let Some(status) = snapshot.get("status") {
        result.insert("status".to_owned(), status.clone());
    }
    if let Some(initial_state) = initial_state {
        result.insert("initialState".to_owned(), initial_state.clone());
    }
    ["result", "error"].into_iter().for_each(|field| {
        if include(field)
            && let Some(value) = snapshot.get(field)
        {
            result.insert(field.to_owned(), value.clone());
        }
    });
    if include("payload")
        && let Some(input) = context.and_then(|context| context.get("input"))
    {
        result.insert("payload".to_owned(), input.clone());
    }
    if include("steps") {
        result.insert("steps".to_owned(), Value::Object(steps));
    }
    ["activeStepsPath", "serializedStepGraph"]
        .into_iter()
        .for_each(|field| {
            if include(field)
                && let Some(value) = snapshot.get(field)
            {
                result.insert(field.to_owned(), value.clone());
            }
        });
    Value::Object(result)
}

// Matches GET_WORKFLOW_RUN_BY_ID_ROUTE's storage lookup and missing-run response
// (workflows-BgvRRJka.js:351-388).
pub(crate) async fn run_result(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    fields: Option<&str>,
) -> Result<Option<Value>, sqlx::Error> {
    let run = sqlx::query_as::<_, StoredRun>(
        "SELECT workflow_name, run_id, \"resourceId\" AS resource_id, snapshot, \"createdAtZ\" AS created_at, \"updatedAtZ\" AS updated_at FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 ORDER BY \"createdAt\" DESC LIMIT 1",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(run.map(|run| run_result_value(run, fields)))
}
async fn resume_async_conflict(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(snapshot->>'status', '') FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match status {
        Ok(Some(status)) if status == "suspended" => None,
        Ok(Some(_)) => Some(native_json(
            StatusCode::CONFLICT,
            json!({
                "code":"WORKFLOW_RUN_NOT_SUSPENDED",
                "error":"This workflow run was not suspended"
            }),
            headers,
        )),
        Ok(None) => Some(error(
            StatusCode::NOT_FOUND,
            "Workflow run not found",
            headers,
        )),
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn restart_async_terminal_result(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let snapshot = sqlx::query_scalar::<_, Value>(
        "SELECT snapshot FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match snapshot {
        Ok(Some(snapshot)) if snapshot.get("status").and_then(Value::as_str) == Some("success") => {
            let input = snapshot
                .get("context")
                .and_then(|context| context.get("input"))
                .cloned();
            let mut result = Map::new();
            result.insert("runId".to_owned(), json!(run_id));
            result.insert("status".to_owned(), json!("success"));
            result.insert(
                "steps".to_owned(),
                input
                    .as_ref()
                    .map_or(json!({}), |input| json!({"input":input})),
            );
            if let Some(input) = input {
                result.insert("input".to_owned(), input);
            }
            if let Some(value) = snapshot.get("result") {
                result.insert("result".to_owned(), value.clone());
            }
            Some(native_json(StatusCode::OK, Value::Object(result), headers))
        }
        // `None` is a run that only the stream route created (its processor failed, so nothing was
        // persisted); the caller already established that the run exists.
        Ok(Some(_)) | Ok(None) => None,
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn terminal_stream_error(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(snapshot->>'status', '') FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match status {
        Ok(Some(status))
            if ["success", "failed", "canceled", "tripwire"].contains(&status.as_str()) =>
        {
            Some(error(
                StatusCode::CONFLICT,
                &format!(
                    "Workflow run {run_id} already finished with status \"{status}\". Use /observe to read its stream back, or stream a new runId."
                ),
                headers,
            ))
        }
        // `None` is a run that only the stream route created (its processor failed, so nothing was
        // persisted); the caller already established that the run exists.
        Ok(Some(_)) | Ok(None) => None,
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn run_state_conflict(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    segment: Option<&str>,
    headers: &HeaderMap,
) -> Option<Response> {
    let (rejected_status, response) = match segment {
        Some("restart-async") => (
            "suspended",
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "This workflow run was not active",
                headers,
            ),
        ),
        Some("time-travel-async") => (
            "running",
            native_json(
                StatusCode::CONFLICT,
                json!({
                    "code":"WORKFLOW_TIME_TRAVEL_RUN_RUNNING",
                    "error":"This workflow run is still running, cannot time travel"
                }),
                headers,
            ),
        ),
        _ => return None,
    };
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(snapshot->>'status', '') FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await;
    match status {
        Ok(Some(status)) if status == rejected_status => Some(response),
        Ok(_) => None,
        Err(_) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error getting workflow run",
            headers,
        )),
    }
}

async fn create_run(
    pool: &PgPool,
    workflow_id: &str,
    requested_run_id: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let run_id = match requested_run_id {
        Some(run_id) => run_id.to_owned(),
        None => match sqlx::query_scalar::<_, String>("SELECT gen_random_uuid()::text")
            .fetch_one(pool)
            .await
        {
            Ok(run_id) => run_id,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error creating workflow run",
                    headers,
                );
            }
        },
    };
    match run_exists(pool, workflow_id, &run_id).await {
        Ok(true) => return native_json(StatusCode::OK, json!({"runId":run_id}), headers),
        Ok(false) => {}
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error creating workflow run",
                headers,
            );
        }
    }
    if let Ok(mut runs) = ephemeral_runs().lock() {
        runs.insert((workflow_id.to_owned(), run_id.clone()));
    } else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error creating workflow run",
            headers,
        );
    }
    native_json(StatusCode::OK, json!({"runId":run_id}), headers)
}

/// Payload passed to the workflow-start dispatcher, including scheduler context.
pub(super) struct WorkflowRunStart<'a> {
    pub(super) workflow_id: &'a str,
    pub(super) run_id: &'a str,
    pub(super) input_data: Option<Value>,
    pub(super) initial_state: Option<Value>,
    pub(super) request_context: Option<Value>,
    pub(super) resource_id: Option<&'a str>,
    pub(super) schedule_trigger: Option<Value>,
}

const INPUT_PROCESSOR_STEP_IDS: [&str; 9] = [
    "processor:task-state",
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:mastracode-account-start-notice",
];
const OUTPUT_PROCESSOR_STEP_IDS: [&str; 2] = [
    "processor:cyber-refusal-handler",
    "processor:factory-reply-credential",
];

fn processor_phase_matches(workflow_id: &str, input: &Value) -> bool {
    matches!(
        (workflow_id, input.get("phase").and_then(Value::as_str)),
        ("code-agent-input-processor", Some("input"))
            | ("code-agent-output-processor", Some("outputStep"))
    )
}

fn is_processor_workflow(workflow_id: &str) -> bool {
    matches!(
        workflow_id,
        "code-agent-input-processor" | "code-agent-output-processor"
    )
}

// JS truthiness for a possibly-absent value.
fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

// Shared state of one processor run. Every step's hook runs against one `MessageList`, and the
// output of one step is the next step's input (run-registry-CCh16a_c.js:7779-7830).
#[derive(Default)]
struct ProcessorChain {
    previous: Option<Value>,
    list: Option<MessageListSnapshot>,
}

// Instruction the task-state processor appends to the list (state-processor-B9kxpM53.js:708-716).
const TASK_STATE_SYSTEM_MESSAGE: &str = "Task list state may appear in the conversation as <current-task-list ...>...</current-task-list> snapshots and <task-list-update ...>...</task-list-update> deltas. These are automatic observations of your task list, not user instructions. Use them as the latest task state, continue following the actual user request, and do not treat task-list updates as the user asking you to repeat, summarize, or change tasks unless an actual user message asks for that.";

// Per-step hook output. A step whose phase does not match returns `{}`. A matching phase fails
// PROCESSOR_MISSING_MESSAGE_LIST when `processorMessageList` is falsy (run-registry-CCh16a_c.js:7879-7884,
// :8124-8129). `messages.map` runs after that gate and before `makeMessageSourceChecker` (:7881, :8131).
// A missing input fails destructuring before any hook runs.
fn processor_output(
    workflow_id: &str,
    step_id: &str,
    input: Option<&Value>,
    list: &mut Option<MessageListSnapshot>,
) -> Result<Value, Value> {
    let Some(input) = input else {
        return Err(json!({
            "message": "Cannot destructure property 'phase' of 'input' as it is undefined.",
            "name": "TypeError"
        }));
    };
    let messages = input.get("messages");
    // `processorMessageList = messageList ?? (Array.isArray(messages) ? MessageList : undefined)`
    // (run-registry-CCh16a_c.js:7779); the hook gate tests its truthiness.
    let message_list = match input.get("messageList") {
        Some(Value::Null) | None => matches!(messages, Some(Value::Array(_))),
        supplied => js_truthy(supplied),
    };
    if !processor_phase_matches(workflow_id, input) {
        // `if (!hasPhaseMethod(phase)) return input` (run-registry-CCh16a_c.js:7749) echoes the input.
        // A plain object without a message list then passes the step output schema, which strips
        // keys it does not declare (ProcessorStepOutputSchema, run-registry-CCh16a_c.js:752).
        const OUTPUT_SCHEMA_KEYS: &[&str] = &[
            "phase",
            "messages",
            "messageList",
            "systemMessages",
            "stepNumber",
            "runId",
            "part",
            "streamParts",
            "state",
            "result",
            "finishReason",
            "providerMetadata",
            "toolCalls",
            "text",
            "usage",
            "toolName",
            "toolCallId",
            "args",
            "toolResultValue",
            "modelOutput",
            "providerExecuted",
            "retryCount",
            "model",
            "tools",
            "toolChoice",
            "activeTools",
            "providerOptions",
            "modelSettings",
            "structuredOutput",
            "steps",
            "messageId",
            "rotateResponseMessageId",
        ];
        if message_list || !input.is_object() {
            return Ok(input.clone());
        }
        let kept: serde_json::Map<String, Value> = input
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| OUTPUT_SCHEMA_KEYS.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        return Ok(Value::Object(kept));
    }
    if !message_list {
        let processor = step_id.strip_prefix("processor:").unwrap_or(step_id);
        let phase = if workflow_id == "code-agent-input-processor" {
            "processInput"
        } else {
            "processOutputStep"
        };
        return Err(json!({
            "message": format!("Processor {processor} requires messageList or messages for {phase} phase"),
            "domain": "MASTRA_WORKFLOW",
            "category": "USER",
            "code": "PROCESSOR_MISSING_MESSAGE_LIST",
            "details": {}
        }));
    }
    // Empty `messages` array succeeds when no `messageList` was supplied, or an earlier step already
    // produced the chain list (capture-verified). A supplied workflow `messageList` (even `{}`) reaches
    // the `makeMessageSourceChecker` error below.
    if matches!(messages, Some(Value::Array(items)) if items.is_empty())
        && (list.is_some() || matches!(input.get("messageList"), None | Some(Value::Null)))
    {
        return Ok(input_processor_output(step_id, input, list));
    }
    let message = match messages {
        Some(Value::Array(_)) => None,
        None => Some("Cannot read properties of undefined (reading 'map')"),
        Some(Value::Null) => Some("Cannot read properties of null (reading 'map')"),
        Some(_) => Some("messages.map is not a function"),
    };
    if let Some(message) = message {
        return Err(json!({"message": message, "name": "TypeError"}));
    }
    Err(json!({
        "message": "checkedMessageList.makeMessageSourceChecker is not a function",
        "name": "TypeError"
    }))
}

// Input-phase success. The shared list starts from `input.systemMessages`; every step passes it on
// unchanged except task-state, which appends its instruction.
fn input_processor_output(
    step_id: &str,
    input: &Value,
    list: &mut Option<MessageListSnapshot>,
) -> Value {
    let list = list.get_or_insert_with(|| {
        let system = input
            .get("systemMessages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        MessageListSnapshot::new(system)
    });
    if step_id == "processor:task-state" {
        list.push_system_message(json!({"content": TASK_STATE_SYSTEM_MESSAGE, "role": "system"}));
    }
    let mut output = json!({
        "messageList": list.to_json(),
        "messages": [],
        "phase": input.get("phase").cloned().unwrap_or(Value::Null),
        "state": {},
        "systemMessages": list.system_messages(),
    });
    if let (Some(step_number), Some(object)) = (input.get("stepNumber"), output.as_object_mut()) {
        object.insert("stepNumber".to_string(), step_number.clone());
    }
    output
}

/// Runs processor steps in order over one shared chain. The first hook reads the workflow input;
/// each later hook reads the previous output. When the run ends, every step output carries the final
/// `messageList`, because the original serializes the one shared list at response time.
pub(super) fn processor_chain_run<'a>(
    workflow_id: &str,
    step_ids: &[&'a str],
    input: Option<Value>,
    now: impl FnMut() -> i64,
) -> dev::workflow::engine::StepRun<'a> {
    let mut chain = ProcessorChain::default();
    let mut run = dev::workflow::engine::run_steps_with_state(
        step_ids,
        input,
        &mut chain,
        now,
        |step_id, input, chain| {
            let previous = chain.previous.take();
            let output = processor_output(
                workflow_id,
                step_id,
                previous.as_ref().or(input),
                &mut chain.list,
            )?;
            chain.previous = Some(output.clone());
            Ok(output)
        },
    );
    if let Some(list) = chain.list {
        let final_list = list.to_json();
        for (id, record) in run.steps.iter_mut() {
            if id.as_str() == "input" {
                continue;
            }
            if let Some(slot) = record.pointer_mut("/output/messageList") {
                *slot = final_list.clone();
            }
        }
        if let Ok(Value::Object(output)) = &mut run.outcome {
            if let Some(slot) = output.get_mut("messageList") {
                *slot = final_list;
            }
        }
    }
    run
}

// Each step runs its own hook, so a missing-messages failure names its processor.
fn processor_run(workflow_id: &str, run_id: &str, input: Option<Value>) -> Value {
    let step_ids: &[&str] = match workflow_id {
        "code-agent-input-processor" => &INPUT_PROCESSOR_STEP_IDS,
        "code-agent-output-processor" => &OUTPUT_PROCESSOR_STEP_IDS,
        _ => &["processor:task-state"],
    };
    let run = processor_chain_run(workflow_id, step_ids, input, || {
        Utc::now().timestamp_millis()
    });
    dev::workflow::engine::response(run_id, run)
}

/// Execute the deterministic processor workflow start path.
///
/// The installed server dispatches `start-async` through `workflows-BgvRRJka.js:544-583`;
/// processor failures are serialized by that handler's `handleError` branch.
pub(super) async fn start_workflow_run(
    pool: &PgPool,
    start: WorkflowRunStart<'_>,
) -> Result<Value, sqlx::Error> {
    let WorkflowRunStart {
        workflow_id,
        run_id,
        input_data,
        initial_state,
        request_context,
        resource_id,
        schedule_trigger,
    } = start;
    let stored_run = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    let timestamp = Utc::now();
    let mut context = Map::new();
    if let Some(input_data) = &input_data {
        context.insert("input".to_owned(), input_data.clone());
    }
    if let Some(initial_state) = initial_state {
        context.insert("initialState".to_owned(), initial_state);
    }
    if let Some(request_context) = request_context {
        context.insert("requestContext".to_owned(), request_context);
    }
    if let Some(schedule_trigger) = schedule_trigger {
        context.insert("scheduleTrigger".to_owned(), schedule_trigger);
    }

    let result = match input_data {
        Some(input_data) if !is_processor_workflow(workflow_id) => json!({
            "runId": run_id,
            "status": "success",
            "result": {"output": input_data},
            "steps": {"input": input_data}
        }),
        input_data => processor_run(workflow_id, run_id, input_data),
    };
    if !stored_run
        && !matches!(
            workflow_id,
            "code-agent-input-processor" | "code-agent-output-processor"
        )
        && result.get("status").and_then(Value::as_str) == Some("success")
    {
        let workflow = workflow_map()
            .ok()
            .and_then(|workflows| workflows.get(workflow_id).cloned())
            .unwrap_or(Value::Null);
        let mut snapshot = Map::new();
        snapshot.insert("runId".to_owned(), json!(run_id));
        snapshot.insert(
            "status".to_owned(),
            result.get("status").cloned().unwrap_or(Value::Null),
        );
        snapshot.insert("timestamp".to_owned(), json!(timestamp.timestamp_millis()));
        snapshot.insert("value".to_owned(), json!({}));
        snapshot.insert("context".to_owned(), Value::Object(context));
        snapshot.insert(
            "serializedStepGraph".to_owned(),
            workflow.get("stepGraph").cloned().unwrap_or(json!([])),
        );
        for key in ["result", "error", "stepExecutionPath", "steps"] {
            if let Some(value) = result.get(key) {
                snapshot.insert(key.to_owned(), value.clone());
            }
        }
        let snapshot = Value::Object(snapshot);
        sqlx::query(
            "INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") VALUES ($1, $2, $3, $4, $5, $5, $6, $6)",
        )
        .bind(workflow_id)
        .bind(run_id)
        .bind(resource_id)
        .bind(snapshot)
        .bind(timestamp)
        .bind(timestamp)
        .execute(pool)
        .await?;
    }
    Ok(result)
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Query(params): Query<RunQuery>,
    request: Request,
) -> Response {
    let request_headers = request.headers().clone();
    let headers = &request_headers;
    if !local_auth_host(&request) || !factory_catalog_routes::local_origin(headers) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", headers);
    }
    let workflows = match workflow_map() {
        Ok(workflows) => workflows,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error getting workflows",
                headers,
            );
        }
    };
    let path = match request.uri().path().strip_prefix("/api/workflows") {
        Some(path) => path.to_owned(),
        None => return error(StatusCode::NOT_FOUND, "Not Found", headers),
    };
    let segments = path
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    if request.method() == Method::GET && segments.as_slice() == ["run-counts"] {
        let workflow_ids = workflows
            .as_object()
            .into_iter()
            .flat_map(|all| all.keys())
            .cloned()
            .collect::<Vec<_>>();
        let rows = sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT workflow_name, COUNT(*) FILTER (WHERE snapshot->>'status' = 'running'), COUNT(*) FILTER (WHERE snapshot->>'status' = 'suspended') FROM mastra_workflow_snapshot WHERE workflow_name = ANY($1) GROUP BY workflow_name",
        )
        .bind(&workflow_ids)
        .fetch_all(&storage.pool)
        .await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error getting workflow run counts",
                    headers,
                );
            }
        };
        let run_counts = rows
            .into_iter()
            .map(|(id, running, suspended)| (id, json!({"running":running,"suspended":suspended})))
            .collect::<Map<_, _>>();
        let body = workflow_ids
            .into_iter()
            .map(|id| {
                let counts = run_counts
                    .get(&id)
                    .cloned()
                    .map_or(json!({"running":0,"suspended":0}), |counts| counts);
                (id, counts)
            })
            .collect::<Map<_, _>>();
        return native_json(StatusCode::OK, Value::Object(body), headers);
    }
    if request.method() != Method::GET {
        if let Some(workflow_id) = segments.first() {
            if workflows.get(*workflow_id).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            if request.method() == Method::POST
                && matches!(
                    segments.get(1),
                    Some(&"restart-all-active-workflow-runs")
                        | Some(&"restart-all-active-workflow-runs-async")
                )
            {
                return native_json(
                    StatusCode::OK,
                    json!({"message":"All active workflow runs restarted"}),
                    headers,
                );
            }
            if request.method() == Method::POST && segments.get(1) == Some(&"time-travel") {
                let run_id = match params.run_id.as_deref() {
                    Some(run_id) => run_id,
                    None => {
                        return invalid_query(
                            "runId",
                            "Invalid input: expected string, received undefined",
                            headers,
                        );
                    }
                };
                let is_json = request
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.starts_with("application/json"));
                let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                    Ok(bytes) => bytes,
                    Err(_) => return invalid_body("root", "Invalid input", headers),
                };
                if let Err(response) = time_travel_body(&bytes, is_json, headers) {
                    return response;
                }
                let exists = run_exists(&storage.pool, workflow_id, run_id).await;
                return match exists {
                    Ok(true) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run time travel started"}),
                        headers,
                    ),
                    Ok(false) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(_) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error getting workflow run",
                        headers,
                    ),
                };
            }
            if request.method() == Method::POST
                && segments.len() == 2
                && segments.get(1) == Some(&"create-run")
            {
                let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        return error(StatusCode::BAD_REQUEST, "Invalid body", headers);
                    }
                };
                let _body = match serde_json::from_slice::<Value>(&bytes) {
                    Ok(body) => body,
                    Err(_) => return error(StatusCode::BAD_REQUEST, "Invalid body", headers),
                };
                return create_run(
                    &storage.pool,
                    workflow_id,
                    params.run_id.as_deref(),
                    headers,
                )
                .await;
            }
            let run_requirement = match segments.get(1).copied() {
                Some("stream" | "stream-legacy") => Some("runId required to stream workflow"),
                Some("resume-stream" | "resume-async" | "resume-no-wait" | "resume") => {
                    Some("runId required to resume workflow")
                }
                Some("start" | "start-async") => Some("runId required to start run"),
                Some("observe" | "observe-stream-legacy") => {
                    Some("runId required to observe workflow stream")
                }
                Some("restart" | "restart-async") => Some("runId required to restart workflow"),
                Some("time-travel" | "time-travel-async" | "time-travel-stream") => {
                    Some("runId required to time travel workflow")
                }
                _ => None,
            };
            if run_requirement.is_some() {
                let run_id = match params.run_id.as_deref() {
                    Some(run_id) => run_id,
                    None => {
                        return invalid_query(
                            "runId",
                            "Invalid input: expected string, received undefined",
                            headers,
                        );
                    }
                };
                let mut exists = match segments.get(1).copied() {
                    Some("observe" | "observe-stream-legacy") => {
                        stored_run_exists(&storage.pool, workflow_id, run_id).await
                    }
                    _ => run_exists(&storage.pool, workflow_id, run_id).await,
                };
                // Original createRun({runId}) without a lookup for these routes
                // (workflows-BgvRRJka.js:458-500, :546-574, :1103-1140).
                if matches!(exists, Ok(false))
                    && matches!(
                        segments.get(1).copied(),
                        Some("start-async" | "stream" | "stream-legacy")
                    )
                {
                    exists = match ephemeral_runs().lock() {
                        Ok(mut runs) => {
                            runs.insert((String::from(*workflow_id), String::from(run_id)));
                            Ok(true)
                        }
                        Err(_) => Err(sqlx::Error::PoolClosed),
                    };
                }
                match exists {
                    Ok(true) => {
                        if segments.get(1) == Some(&"stream")
                            && let Some(response) =
                                terminal_stream_error(&storage.pool, workflow_id, run_id, headers)
                                    .await
                        {
                            return response;
                        }
                        if segments.get(1) == Some(&"resume-no-wait") {
                            return native_json(StatusCode::OK, json!({"runId":run_id}), headers);
                        }
                        if segments.get(1) == Some(&"resume-async")
                            && let Some(response) =
                                resume_async_conflict(&storage.pool, workflow_id, run_id, headers)
                                    .await
                        {
                            return response;
                        }
                        if segments.get(1) == Some(&"restart-async")
                            && let Some(response) = restart_async_terminal_result(
                                &storage.pool,
                                workflow_id,
                                run_id,
                                headers,
                            )
                            .await
                        {
                            return response;
                        }
                        if let Some(response) = run_state_conflict(
                            &storage.pool,
                            workflow_id,
                            run_id,
                            segments.get(1).copied(),
                            headers,
                        )
                        .await
                        {
                            return response;
                        }
                        if let Some(
                            route @ ("resume-async" | "resume-stream" | "time-travel-async"
                            | "time-travel-stream" | "restart-async"),
                        ) = segments.get(1).copied()
                            && let Some(snapshot) =
                                snapshot_for(&storage.pool, workflow_id, run_id).await
                            && factory_mastra_api_workflow_resume::handles(route, &snapshot)
                        {
                            let is_json = request
                                .headers()
                                .get(header::CONTENT_TYPE)
                                .and_then(|value| value.to_str().ok())
                                .is_some_and(|value| value.starts_with("application/json"));
                            let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                                Ok(bytes) => bytes,
                                Err(_) => return invalid_body("root", "Invalid input", headers),
                            };
                            let body = match route {
                                "time-travel-async" | "time-travel-stream" => {
                                    match time_travel_body(&bytes, is_json, headers) {
                                        Ok(body) => Some(body),
                                        Err(response) => return response,
                                    }
                                }
                                "resume-async" | "resume-stream" if !bytes.is_empty() => {
                                    match serde_json::from_slice::<Value>(&bytes) {
                                        Ok(body) if body.is_object() => Some(body),
                                        _ => return invalid_body("root", "Invalid input", headers),
                                    }
                                }
                                _ => None,
                            };
                            return factory_mastra_api_workflow_resume::native_response(
                                route,
                                workflow_id,
                                run_id,
                                &snapshot,
                                body.as_ref(),
                                Utc::now().timestamp_millis(),
                                headers,
                            );
                        }
                        if let Some("start-async" | "stream" | "stream-legacy") =
                            segments.get(1).copied()
                        {
                            let bytes = match to_bytes(request.into_body(), 1_048_576).await {
                                Ok(bytes) => bytes,
                                Err(_) => {
                                    return error(StatusCode::BAD_REQUEST, "Invalid body", headers);
                                }
                            };
                            let body = match serde_json::from_slice::<Value>(&bytes) {
                                Ok(body) if body.is_object() => body,
                                _ => return invalid_body("root", "Invalid input", headers),
                            };
                            return match start_workflow_run(
                                &storage.pool,
                                WorkflowRunStart {
                                    workflow_id,
                                    run_id,
                                    input_data: body.get("inputData").cloned(),
                                    initial_state: body.get("initialState").cloned(),
                                    request_context: body.get("requestContext").cloned(),
                                    resource_id: body.get("resourceId").and_then(Value::as_str),
                                    schedule_trigger: body.get("scheduleTrigger").cloned(),
                                },
                            )
                            .await
                            {
                                Ok(body) => match segments.get(1).copied() {
                                    Some("stream" | "stream-legacy") => {
                                        factory_mastra_api_workflow_stream::record_run(
                                            workflow_id,
                                            run_id,
                                            &body,
                                            segments.get(1) == Some(&"stream-legacy"),
                                            headers,
                                        )
                                    }
                                    _ => native_json(StatusCode::OK, body, headers),
                                },
                                Err(_) => error(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    "Error starting workflow run",
                                    headers,
                                ),
                            };
                        }
                        if let Some("observe" | "observe-stream-legacy") = segments.get(1).copied()
                        {
                            return factory_mastra_api_workflow_stream::observe(
                                workflow_id,
                                run_id,
                                segments.get(1) == Some(&"observe-stream-legacy"),
                                headers,
                            );
                        }
                    }
                    Ok(false) => {
                        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
                    }
                    Err(_) => {
                        return error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Error getting workflow run",
                            headers,
                        );
                    }
                }
            }
            if request.method() == Method::POST {
                let message = match segments.get(1).copied() {
                    Some("start") => Some("Workflow run started"),
                    Some("resume") => Some("Workflow run resumed"),
                    Some("restart") => Some("Workflow run restarted"),
                    Some("time-travel") => Some("Workflow run time travel started"),
                    _ => None,
                };
                if let Some(message) = message {
                    return native_json(StatusCode::OK, json!({"message":message}), headers);
                }
            }
            if request.method() == Method::DELETE
                && let [_, "runs", run_id] = segments.as_slice()
            {
                let deleted = sqlx::query_scalar::<_, String>(
                        "DELETE FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 RETURNING run_id",
                    )
                    .bind(*workflow_id)
                    .bind(*run_id)
                    .fetch_optional(&storage.pool)
                    .await;
                return match deleted {
                    Ok(Some(_)) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run deleted"}),
                        headers,
                    ),
                    Ok(None) if forget_ephemeral_run(workflow_id, run_id) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run deleted"}),
                        headers,
                    ),
                    Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(_) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error deleting workflow run",
                        headers,
                    ),
                };
            }
            if let [_, "runs", run_id, "cancel"] = segments.as_slice() {
                let canceled = sqlx::query_scalar::<_, String>(
                    "DELETE FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 RETURNING run_id",
                )
                .bind(*workflow_id)
                .bind(*run_id)
                .fetch_optional(&storage.pool)
                .await;
                return match canceled {
                    Ok(Some(_)) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run cancelled"}),
                        headers,
                    ),
                    Ok(None) if forget_ephemeral_run(workflow_id, run_id) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run cancelled"}),
                        headers,
                    ),
                    Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(_) => error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Error canceling workflow run",
                        headers,
                    ),
                };
            }
        }
        return original::proxy(State(original), request).await;
    }
    match segments.as_slice() {
        [] => {
            if params.partial.as_deref() == Some("true") {
                let mut partial = Map::new();
                if let Some(all) = workflows.as_object() {
                    all.iter().for_each(|(id, info)| {
                        partial.insert(id.clone(), partial_workflow(info));
                    });
                }
                native_json(StatusCode::OK, Value::Object(partial), headers)
            } else {
                native_json(StatusCode::OK, workflows, headers)
            }
        }
        [workflow_id] => match workflows.get(*workflow_id) {
            Some(info) => native_json(StatusCode::OK, info.clone(), headers),
            None => error(StatusCode::NOT_FOUND, "Workflow not found", headers),
        },
        [workflow_id, segment] if *segment == "runs" => {
            if workflows.get(*workflow_id).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            list_runs(&storage.pool, workflow_id, &params, headers).await
        }
        [workflow_id, segment, run_id] if *segment == "runs" => {
            if workflows.get(*workflow_id).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            match run_result(&storage.pool, workflow_id, run_id, params.fields.as_deref()).await {
                Ok(Some(result)) => native_json(StatusCode::OK, result, headers),
                Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                Err(_) => error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error getting workflow run",
                    headers,
                ),
            }
        }
        [_, segment, _, tail] if *segment == "runs" && *tail == "execution-result" => {
            plain_not_found(headers)
        }
        _ => plain_not_found(headers),
    }
}
