use axum::{
    Extension,
    body::to_bytes,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use mastra_pg::{
    workflow_run_guard::lock_workflow_run,
    workflow_snapshot_compat::MAX_WORKFLOW_RUN_DETAIL_BYTES,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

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

pub(crate) async fn run_exists(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    Ok(exists || ephemeral_run_exists(workflow_id, run_id))
}

use super::factory_mastra_api_workflow_resume;
use super::factory_mastra_api_workflow_stream;
use super::{
    Original, ProjectReads, factory_catalog_routes, factory_health, local_auth_host, native_json,
};

const WORKFLOWS: &str = include_str!("factory-mastra-api-workflows.json");
const WORKFLOW_COUNTS_READ_TIME: Duration = Duration::from_secs(5);

#[path = "factory-mastra-api-workflow-run-detail.rs"]
pub(super) mod run_detail;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunQuery {
    partial: Option<String>,
    #[serde(rename = "page")]
    _page: Option<String>,
    #[serde(rename = "perPage")]
    _per_page: Option<String>,
    #[serde(rename = "limit")]
    _limit: Option<String>,
    #[serde(rename = "offset")]
    _offset: Option<String>,
    #[serde(rename = "fromDate")]
    _from_date: Option<String>,
    #[serde(rename = "toDate")]
    _to_date: Option<String>,
    #[serde(rename = "resourceId")]
    _resource_id: Option<String>,
    #[serde(rename = "status")]
    _status: Option<String>,
    #[serde(rename = "summary")]
    _summary: Option<String>,
    run_id: Option<String>,
}

pub(super) fn workflow_map() -> Result<Value, serde_json::Error> {
    serde_json::from_str(WORKFLOWS)
}

pub(super) fn workflow_is_registered(workflow_id: &str) -> bool {
    workflow_map().is_ok_and(|map| map.get(workflow_id).is_some())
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

async fn cancel_workflow_run(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Response {
    let found = sqlx::query_scalar::<_, bool>(
        r#"WITH target AS MATERIALIZED (
               SELECT workflow_name, run_id, snapshot->>'status' AS status
                 FROM mastra_workflow_snapshot
                WHERE workflow_name = $1 AND run_id = $2
                  FOR NO KEY UPDATE
           ), canceled AS (
               UPDATE mastra_workflow_snapshot AS run
                  SET snapshot = jsonb_set(run.snapshot, '{status}', '"canceled"'::jsonb),
                      "updatedAt" = now() AT TIME ZONE 'UTC', "updatedAtZ" = now()
                 FROM target
                WHERE run.workflow_name = target.workflow_name AND run.run_id = target.run_id
                  AND coalesce(target.status, '') NOT IN ('success', 'failed', 'canceled', 'tripwire', 'bailed')
           )
           SELECT EXISTS(SELECT 1 FROM target)"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(pool)
    .await;
    match found {
        Ok(found) if found || ephemeral_run_exists(workflow_id, run_id) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run cancelled"}),
            headers,
        ),
        Ok(_) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(cause) => {
            tracing::warn!(%cause, "Could not cancel workflow run");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error canceling workflow run",
                headers,
            )
        }
    }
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
        Ok(Some(_)) => None,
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
        Ok(Some(_)) => None,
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

pub(super) fn is_processor_workflow(workflow_id: &str) -> bool {
    matches!(
        workflow_id,
        "code-agent-input-processor" | "code-agent-output-processor"
    )
}

fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|value| value != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

fn default_message_list(input: &Value) -> Value {
    let versions = json!({"aiV4": {}, "aiV5": {}, "aiV6": {}});
    json!({
        "_agentNetworkAppend": false,
        "all": {"aiV4": {}, "aiV5": {}, "aiV6": {}, "aiV7": {}},
        "assetDownloads": {},
        "filterIncompleteToolCalls": true,
        "input": versions,
        "inputPersisted": versions,
        "isRecording": false,
        "liveArrivals": 0,
        "livePlacement": {},
        "memoryInfo": null,
        "messages": input["messages"],
        "recordedEvents": [],
        "remembered": versions,
        "rememberedPersisted": versions,
        "response": versions,
        "responseMessageSplits": {},
        "responsePersisted": versions,
        "seenAsStored": {},
        "spanRecordings": {},
        "stateManager": {
            "memoryMessages": {},
            "memoryMessagesPersisted": {},
            "newResponseMessages": {},
            "newResponseMessagesPersisted": {},
            "newUserMessages": {},
            "newUserMessagesPersisted": {},
            "userContextMessages": {},
            "userContextMessagesPersisted": {}
        },
        "systemMessages": input["systemMessages"],
        "taggedSystemMessages": {},
        "unavailableAttachmentUpdates": {}
    })
}

pub(super) fn processor_output(
    workflow_id: &str,
    step_id: &str,
    input: Option<&Value>,
) -> Result<Value, Value> {
    let Some(input) = input else {
        return Err(json!({
            "message": "Cannot destructure property 'phase' of 'input' as it is undefined.",
            "name": "TypeError"
        }));
    };
    if !processor_phase_matches(workflow_id, input) {
        return Ok(json!({}));
    }
    let messages = input.get("messages");
    let message_list = match input.get("messageList") {
        Some(Value::Null) | None => matches!(messages, Some(Value::Array(_))),
        supplied => js_truthy(supplied),
    };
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
    let message = match messages {
        Some(Value::Array(_)) => None,
        None => Some("Cannot read properties of undefined (reading 'map')"),
        Some(Value::Null) => Some("Cannot read properties of null (reading 'map')"),
        Some(_) => Some("messages.map is not a function"),
    };
    if let Some(message) = message {
        return Err(json!({"message": message, "name": "TypeError"}));
    }
    if matches!(input.get("messageList"), None | Some(Value::Null)) {
        let mut output = input.clone();
        let mut system = input["systemMessages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if workflow_id == "code-agent-input-processor" {
            system.push(
                json!({"role":"system", "content":super::factory_mastra_task_state::INPUT_NOTICE}),
            );
        }
        output["systemMessages"] = Value::Array(system);
        if output["state"].is_null() {
            output["state"] = json!({});
        }
        output["messageList"] = default_message_list(&output);
        return Ok(output);
    }
    Err(json!({
        "message": "checkedMessageList.makeMessageSourceChecker is not a function",
        "name": "TypeError"
    }))
}

fn processor_run(workflow_id: &str, run_id: &str, input: Option<Value>) -> Value {
    let step_ids: &[&str] = match workflow_id {
        "code-agent-input-processor" => &INPUT_PROCESSOR_STEP_IDS,
        "code-agent-output-processor" => &OUTPUT_PROCESSOR_STEP_IDS,
        _ => &["processor:task-state"],
    };
    let run = dev::workflow::engine::run_steps(
        step_ids,
        input,
        || Utc::now().timestamp_millis(),
        |step_id, input| processor_output(workflow_id, step_id, input),
    );
    dev::workflow::engine::response(run_id, run)
}

pub(super) async fn persist_scheduled_processor(
    conn: &mut sqlx::PgConnection,
    start: WorkflowRunStart<'_>,
    timestamp: chrono::DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let result = processor_run(start.workflow_id, start.run_id, start.input_data.clone());
    let initial_state = start.initial_state.clone().unwrap_or_else(|| json!({}));
    let mut context = Map::new();
    for (key, value) in [
        ("input", start.input_data),
        ("initialState", start.initial_state),
        ("requestContext", start.request_context),
        ("scheduleTrigger", start.schedule_trigger),
    ] {
        if let Some(value) = value {
            context.insert(key.to_owned(), value);
        }
    }
    let mut snapshot = result
        .as_object()
        .cloned()
        .map_or_else(Map::new, |fields| fields);
    snapshot.insert("timestamp".to_owned(), json!(timestamp.timestamp_millis()));
    snapshot.insert("value".to_owned(), initial_state);
    snapshot.insert("context".to_owned(), Value::Object(context));
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_snapshot
           (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, $4, $5, $5, $6, $6)"#,
    )
    .bind(start.workflow_id)
    .bind(start.run_id)
    .bind(start.resource_id)
    .bind(Value::Object(snapshot))
    .bind(timestamp.naive_utc())
    .bind(timestamp)
    .execute(conn)
    .await?;
    Ok(result)
}

fn start_snapshot(
    result: &Value,
    body: &Value,
    workflow: &Value,
    timestamp: chrono::DateTime<Utc>,
) -> Value {
    let mut request_context = body["requestContext"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    request_context.retain(|key, _| !key.starts_with("mastra__") && !key.starts_with("__mastra_"));
    let state = body.get("initialState").filter(|state| !state.is_null());
    let last_step = result["stepExecutionPath"]
        .as_array()
        .and_then(|path| path.len().checked_sub(1));
    let mut snapshot = json!({
        "runId": result["runId"],
        "status": result["status"],
        "timestamp": timestamp.timestamp_millis(),
        "value": state.cloned().unwrap_or_else(|| json!({})),
        "context": result["steps"],
        "requestContext": request_context,
        "stepExecutionPath": result["stepExecutionPath"],
        "activePaths": last_step.into_iter().collect::<Vec<_>>(),
        "activeStepsPath": {},
        "serializedStepGraph": workflow["stepGraph"],
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {},
    });
    for key in ["result", "error"] {
        if let Some(value) = result.get(key) {
            snapshot[key] = value.clone();
        }
    }
    snapshot
}

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Native workflow start does not support journal-backed runs")]
    JournalRun,
    #[error("Workflow snapshot exceeds the run read budget")]
    SnapshotBudget,
}

async fn start_workflow_run(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    run_id: &str,
    body: &Value,
    existing_only: bool,
) -> Result<Option<Value>, StartError> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    lock_workflow_run(&mut tx, workflow_id, run_id).await?;
    let has_journal = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_one(&mut *tx)
    .await?;
    if has_journal {
        return Err(StartError::JournalRun);
    }
    if existing_only {
        let stored = sqlx::query_scalar::<_, String>(
            "SELECT run_id FROM public.mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2 FOR NO KEY UPDATE",
        )
        .bind(workflow_id)
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?;
        if stored.is_none() && !ephemeral_run_exists(workflow_id, run_id) {
            return Ok(None);
        }
    }
    let resource_id = if existing_only {
        None
    } else {
        body["resourceId"].as_str()
    };
    let result = processor_run(workflow_id, run_id, body.get("inputData").cloned());
    let timestamp = Utc::now();
    let snapshot = start_snapshot(&result, body, workflow, timestamp);
    let written = sqlx::query(
        r#"INSERT INTO public.mastra_workflow_snapshot AS run
           (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, $4, $5, $5, $6, $6)
           ON CONFLICT (workflow_name, run_id) DO UPDATE SET
               "resourceId" = COALESCE(EXCLUDED."resourceId", run."resourceId"),
               snapshot = EXCLUDED.snapshot,
               "updatedAt" = EXCLUDED."updatedAt", "updatedAtZ" = EXCLUDED."updatedAtZ""#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(resource_id)
    .bind(snapshot)
    .bind(timestamp.naive_utc())
    .bind(timestamp)
    .execute(&mut *tx)
    .await?;
    if written.rows_affected() == 0 {
        return Err(sqlx::Error::RowNotFound.into());
    }
    check_start_snapshot_budget(&mut tx, workflow_id, run_id).await?;
    tx.commit().await?;
    forget_ephemeral_run(workflow_id, run_id);
    Ok(Some(result))
}

async fn check_start_snapshot_budget(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: &str,
    run_id: &str,
) -> Result<(), StartError> {
    let oversized: bool = sqlx::query_scalar(
        r#"SELECT CASE WHEN pg_column_size(snapshot) > remaining THEN true
                  ELSE octet_length(snapshot::text) > remaining END
           FROM public.mastra_workflow_snapshot
           CROSS JOIN LATERAL (SELECT $3::bigint - COALESCE(octet_length("resourceId"), 0) AS remaining) budget
           WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(MAX_WORKFLOW_RUN_DETAIL_BYTES)
    .fetch_one(&mut **tx)
    .await?;
    if oversized {
        return Err(StartError::SnapshotBudget);
    }
    Ok(())
}

async fn workflow_execution_body(
    request: Request,
    headers: &HeaderMap,
    allow_empty: bool,
) -> Result<Value, Response> {
    let bytes = match to_bytes(request.into_body(), 1_048_576).await {
        Ok(bytes) => bytes,
        Err(_) => return Err(error(StatusCode::BAD_REQUEST, "Invalid body", headers)),
    };
    if allow_empty && bytes.is_empty() {
        return Ok(json!({}));
    }
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(body) if body.is_object() => Ok(body),
        _ => Err(invalid_body("root", "Invalid input", headers)),
    }
}

async fn handle_start(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    run_id: Option<&str>,
    existing_only: bool,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let generated;
    let run_id = match run_id.filter(|run_id| !run_id.is_empty()) {
        Some(run_id) => run_id,
        None if !existing_only => {
            generated = uuid::Uuid::new_v4().to_string();
            &generated
        }
        None => {
            return invalid_query(
                "runId",
                "Invalid input: expected string, received undefined",
                headers,
            );
        }
    };
    let body = match workflow_execution_body(request, headers, true).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    match start_workflow_run(pool, workflow_id, workflow, run_id, &body, existing_only).await {
        Ok(Some(_)) if existing_only => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run started"}),
            headers,
        ),
        Ok(Some(result)) => native_json(StatusCode::OK, result, headers),
        Ok(None) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(StartError::JournalRun) => error(
            StatusCode::CONFLICT,
            "Native workflow start does not support journal-backed runs",
            headers,
        ),
        Err(StartError::SnapshotBudget) => error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Workflow snapshot exceeds the run read budget",
            headers,
        ),
        Err(cause) => {
            tracing::warn!(%cause, "Could not persist workflow start");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error starting workflow run",
                headers,
            )
        }
    }
}

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().strip_prefix("/api/workflows").map(str::to_owned);
    let segments = path.as_deref().into_iter().flat_map(|path| path.split('/'))
        .filter(|segment| !segment.is_empty()).collect::<Vec<_>>();
    let is_list = request.method() == Method::GET && matches!(segments.as_slice(), [_, "runs"]);
    let is_detail = request.method() == Method::GET && matches!(segments.as_slice(), [_, "runs", _]);
    let params = if is_list || is_detail {
        RunQuery::default()
    } else {
        match Query::<RunQuery>::try_from_uri(request.uri()) {
            Ok(Query(params)) => params,
            Err(rejection) => return rejection.into_response(),
        }
    };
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
    if path.is_none() {
        return error(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    if is_list && let [workflow_id, "runs"] = segments.as_slice() {
        use super::factory_mastra_api_builder::run_list;

        let query = request.uri().query().unwrap_or_default();
        let params = match run_list::parse(query, headers) {
            Ok(params) => params,
            Err(response) => return response,
        };
        let page = match params.pagination(headers) {
            Ok(page) => page,
            Err(response) => return response,
        };
        if workflows.get(*workflow_id).is_none() {
            return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
        }
        return run_list::read(&storage.pool, workflow_id, params, page, headers).await;
    }
    if request.method() == Method::GET && segments.as_slice() == ["run-counts"] {
        let workflow_ids = workflows
            .as_object()
            .into_iter()
            .flat_map(|all| all.keys())
            .cloned()
            .collect::<Vec<_>>();
        let rows = tokio::time::timeout(WORKFLOW_COUNTS_READ_TIME, async {
            let mut tx = storage.pool.begin().await?;
            sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
                .execute(&mut *tx)
                .await?;
            let rows = sqlx::query_as::<_, (String, i64, i64)>(
                "WITH candidates AS MATERIALIZED (SELECT workflow_name, run_id, \"createdAt\", false AS journal, snapshot->>'status' AS status FROM public.mastra_workflow_snapshot WHERE workflow_name = ANY($1) UNION ALL SELECT workflow_name, run_id, \"createdAt\", true AS journal, status FROM public.mastra_workflow_runs WHERE workflow_name = ANY($1)), effective AS MATERIALIZED (SELECT DISTINCT ON (workflow_name, run_id) workflow_name, run_id, status FROM candidates ORDER BY workflow_name, run_id, \"createdAt\" DESC, journal) SELECT workflow_name, COUNT(*) FILTER (WHERE status = 'running'), COUNT(*) FILTER (WHERE status = 'suspended') FROM effective GROUP BY workflow_name",
            )
            .bind(&workflow_ids)
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(rows)
        })
        .await;
        let rows = match rows {
            Ok(Ok(rows)) => rows,
            Ok(Err(sqlx::Error::Database(database_error)))
                if database_error.code().as_deref() == Some("57014") =>
            {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Workflow run counts exceed the read budget",
                    headers,
                );
            }
            Err(_) => {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Workflow run counts exceed the read budget",
                    headers,
                );
            }
            Ok(Err(_)) => {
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
            let Some(workflow) = workflows.get(*workflow_id) else {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            };
            if request.method() == Method::POST
                && let [_, route @ ("start" | "start-async")] = segments.as_slice()
            {
                return handle_start(
                    &storage.pool,
                    workflow_id,
                    workflow,
                    params.run_id.as_deref(),
                    *route == "start",
                    request,
                    headers,
                )
                .await;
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
                let mut exists = run_exists(&storage.pool, workflow_id, run_id).await;
                if matches!(exists, Ok(false))
                    && matches!(segments.get(1).copied(), Some("stream" | "stream-legacy"))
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
                        if let Some(route @ ("stream" | "stream-legacy")) = segments.get(1).copied() {
                            let body =
                                match workflow_execution_body(request, headers, false).await {
                                    Ok(body) => body,
                                    Err(response) => return response,
                                };
                            let result =
                                processor_run(workflow_id, run_id, body.get("inputData").cloned());
                            return factory_mastra_api_workflow_stream::record_run(
                                workflow_id,
                                run_id,
                                &result,
                                route == "stream-legacy",
                                headers,
                            );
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
                return cancel_workflow_run(&storage.pool, workflow_id, run_id, headers).await;
            }
        }
        if request.method() == Method::POST
            && segments.len() == 2
            && matches!(
                segments.get(1).copied(),
                Some(
                    "resume-stream"
                        | "resume-async"
                        | "restart-async"
                        | "time-travel-async"
                        | "time-travel-stream"
                )
            )
        {
            return native_json(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error":"native_route_unavailable"}),
                headers,
            );
        }
        return plain_not_found(headers);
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
        [workflow_id, "runs", run_id] => {
            let fields = match run_detail::fields(request.uri().query(), headers) {
                Ok(fields) => fields,
                Err(response) => return response,
            };
            let workflow_id = run_detail::decode_segment(workflow_id);
            if workflows.get(workflow_id.as_ref()).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            run_detail::read(
                &storage.pool,
                &workflow_id,
                &run_detail::decode_segment(run_id),
                fields,
                "Error getting workflow run",
                headers,
            )
            .await
        }
        [_, segment, _, tail] if *segment == "runs" && *tail == "execution-result" => {
            plain_not_found(headers)
        }
        _ => plain_not_found(headers),
    }
}

#[cfg(test)]
#[path = "factory-mastra-api-workflows-cancel-tests.rs"]
mod cancel_tests;
#[cfg(test)]
#[path = "factory-mastra-api-workflows-start-tests.rs"]
mod start_tests;
#[cfg(test)]
mod processor_tests {
    use serde_json::json;

    use super::{processor_output, processor_run};

    #[test]
    fn implicit_message_list_matches_recorded_processors() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../app/tests/fixtures/workflow-processors.json"
        ))
        .unwrap();
        for case in cases {
            let run = processor_run(
                case["workflow"].as_str().unwrap(),
                "run",
                Some(case["input"].clone()),
            );
            assert_eq!(run["status"], "success");
            assert_eq!(run["result"], case["result"]);
            for (key, step) in run["steps"].as_object().unwrap() {
                if key != "input" {
                    assert_eq!(step["output"], case["result"], "{key}");
                }
            }
        }
    }

    #[test]
    fn supplied_invalid_message_list_keeps_original_failure() {
        let input = json!({"phase":"input","messages":[],"messageList":{}});
        let error = processor_output(
            "code-agent-input-processor",
            "processor:task-state",
            Some(&input),
        )
        .expect_err("an invalid supplied MessageList must still fail");
        assert_eq!(
            error["message"],
            "checkedMessageList.makeMessageSourceChecker is not a function"
        );
    }
}
