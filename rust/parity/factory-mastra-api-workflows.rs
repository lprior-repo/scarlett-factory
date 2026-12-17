use axum::{
    Extension,
    body::to_bytes,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use mastra_pg::{
    workflow_lifecycle::{
        CancelV2WorkflowRunOutcome, WorkflowLifecycleError, WorkflowRunResourceScope,
        cancel_v2_workflow_run, delete_v2_workflow_run, load_v2_workflow_run_status,
    },
    workflow_snapshot_compat::{WorkflowRunDetailError, read_v2_workflow_run_detail},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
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

async fn run_status(
    pool: &PgPool,
    workflow: &str,
    run: &str,
) -> Result<Option<String>, WorkflowLifecycleError> {
    load_v2_workflow_run_status(pool, workflow, run, WorkflowRunResourceScope::Unscoped).await
}

pub(crate) async fn run_exists(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
) -> Result<bool, WorkflowLifecycleError> {
    Ok(run_status(pool, workflow_id, run_id).await?.is_some()
        || ephemeral_run_exists(workflow_id, run_id))
}

use super::factory_mastra_api_workflow_resume;
use super::factory_mastra_api_workflow_stream;
use super::{
    Original, ProjectReads, factory_catalog_routes, factory_health, local_auth_host, native_json,
};

const WORKFLOWS: &str = include_str!("factory-mastra-api-workflows.json");

#[path = "factory-mastra-api-workflows-execution.rs"]
mod execution;
pub(super) use execution::{NATIVE_ORIGIN, StartError, persist_scheduled_processor};
use execution::{MountedRun, handle_replay, handle_start, handle_stream};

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

async fn snapshot_for(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
) -> Result<Option<Value>, WorkflowRunDetailError> {
    Ok(read_v2_workflow_run_detail(pool, workflow_id, run_id)
        .await?
        .map(|run| run.snapshot))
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
    match cancel_v2_workflow_run(pool, workflow_id, run_id, WorkflowRunResourceScope::Unscoped).await {
        Ok(outcome)
            if !matches!(outcome, CancelV2WorkflowRunOutcome::Missing)
                || ephemeral_run_exists(workflow_id, run_id) =>
        {
            native_json(
                StatusCode::OK,
                json!({"message":"Workflow run cancelled"}),
                headers,
            )
        }
        Ok(_) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
        Err(WorkflowLifecycleError::ActiveOwner { .. }) => owner_conflict(headers),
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

fn owner_conflict(headers: &HeaderMap) -> Response {
    error(
        StatusCode::CONFLICT,
        "Workflow run is currently owned by another executor",
        headers,
    )
}

async fn restart_async_terminal_result(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let snapshot = snapshot_for(pool, workflow_id, run_id).await;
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

fn run_state_conflict(
    route: &str,
    status: Option<&str>,
    headers: &HeaderMap,
) -> Option<Response> {
    match (route, status) {
        ("resume-async", None) => Some(error(
            StatusCode::NOT_FOUND, "Workflow run not found", headers,
        )),
        ("resume-async", Some(status)) if status != "suspended" => Some(native_json(
            StatusCode::CONFLICT,
            json!({"code":"WORKFLOW_RUN_NOT_SUSPENDED","error":"This workflow run was not suspended"}),
            headers,
        )),
        ("restart-async", Some("suspended")) => Some(error(
            StatusCode::INTERNAL_SERVER_ERROR, "This workflow run was not active", headers,
        )),
        ("time-travel-async", Some("running")) => Some(native_json(
            StatusCode::CONFLICT,
            json!({"code":"WORKFLOW_TIME_TRAVEL_RUN_RUNNING","error":"This workflow run is still running, cannot time travel"}),
            headers,
        )),
        _ => None,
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
        let rows = sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT workflow_name, COUNT(*) FILTER (WHERE status = 'running'), COUNT(*) FILTER (WHERE status = 'suspended') FROM public.mastra_workflow_runs WHERE workflow_name = ANY($1) GROUP BY workflow_name",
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
            if request.method() == Method::POST
                && let [_, route @ (
                    "stream" | "stream-legacy" | "resume-stream" | "resume-async"
                    | "resume-no-wait" | "resume" | "observe" | "observe-stream-legacy"
                    | "restart" | "restart-async" | "time-travel" | "time-travel-async"
                    | "time-travel-stream"
                )] = segments.as_slice()
            {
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
                let run = MountedRun {
                    pool: &storage.pool,
                    workflow_id,
                    workflow,
                    run_id,
                };
                let route = *route;
                if matches!(route, "stream" | "stream-legacy") {
                    return handle_stream(run, route == "stream-legacy", request, headers).await;
                }
                let status = match run_status(&storage.pool, workflow_id, run_id).await {
                    Ok(status) => status,
                    Err(cause) => {
                        tracing::warn!(%cause, "Could not read workflow status");
                        return error(StatusCode::INTERNAL_SERVER_ERROR, "Error getting workflow run", headers);
                    }
                };
                if status.is_none() && !ephemeral_run_exists(workflow_id, run_id) {
                    return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
                }
                if let Some(response) = run_state_conflict(route, status.as_deref(), headers) {
                    return response;
                }
                match route {
                    "resume-no-wait" => {
                        return native_json(StatusCode::OK, json!({"runId":run_id}), headers);
                    }
                    "restart-async" if status.as_deref() == Some("success") => {
                        if let Some(response) = restart_async_terminal_result(&storage.pool, workflow_id, run_id, headers).await {
                            return response;
                        }
                    }
                    "restart-async" if status.is_none() => {
                        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
                    }
                    "observe" | "observe-stream-legacy" => {
                        return factory_mastra_api_workflow_stream::observe(
                            workflow_id, run_id, route == "observe-stream-legacy", headers,
                        );
                    }
                    _ if status.as_deref().is_some_and(|status| {
                        factory_mastra_api_workflow_resume::handles(route, status)
                    }) => return handle_replay(run, route, request, headers).await,
                    _ => {}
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
                let run_id = run_detail::decode_segment(run_id);
                return match delete_v2_workflow_run(
                    &storage.pool, workflow_id, &run_id, WorkflowRunResourceScope::Unscoped,
                ).await {
                    Ok(deleted) if forget_ephemeral_run(workflow_id, &run_id) || deleted => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run deleted"}),
                        headers,
                    ),
                    Ok(_) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(WorkflowLifecycleError::ActiveOwner { .. }) => owner_conflict(headers),
                    Err(WorkflowLifecycleError::SharedLineage { .. }) => error(
                        StatusCode::CONFLICT,
                        "Workflow run is retained because other runs depend on its state",
                        headers,
                    ),
                    Err(cause) => {
                        tracing::warn!(%cause, "Could not delete workflow run");
                        error(StatusCode::INTERNAL_SERVER_ERROR, "Error deleting workflow run", headers)
                    }
                };
            }
            if request.method() == Method::POST
                && let [_, "runs", run_id, "cancel"] = segments.as_slice()
            {
                return cancel_workflow_run(
                    &storage.pool, workflow_id, &run_detail::decode_segment(run_id), headers,
                ).await;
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
