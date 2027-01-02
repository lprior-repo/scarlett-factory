use axum::{
    Extension,
    body::to_bytes,
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use scarlett_runtime::pg::workflow_lifecycle::{
    CancelV2WorkflowRunOutcome, WorkflowLifecycleError, WorkflowRunResourceScope,
    cancel_v2_workflow_run, delete_v2_workflow_run, load_v2_workflow_run_status,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::sync::LazyLock;

async fn run_status(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    project_id: &str,
) -> Result<Option<String>, WorkflowLifecycleError> {
    load_v2_workflow_run_status(
        pool,
        workflow,
        run,
        WorkflowRunResourceScope::Project {
            project_id,
            resource_id: None,
        },
    )
    .await
}

use super::contract::agent_api::stored_scope::StoredScope;
use super::{
    Original, ProjectReads, catalog_routes, health, local_auth_host, native_json,
};

use super::workflow_live_catalog as catalog;
#[path = "workflow-project.rs"]
pub(in super::super) mod project_scope;

#[path = "workflows-execution.rs"]
mod execution;
use execution::{
    MountedRun, handle_replay, handle_start, handle_start_async, handle_stream,
    persist_prepared_run,
};
pub(super) use execution::{NATIVE_ORIGIN, StartError, dynamic, persist_scheduled_processor};

#[path = "workflow-follow.rs"]
mod follow;

#[path = "workflow-run-detail.rs"]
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
    offset: Option<String>,
    #[serde(rename = "fromDate")]
    _from_date: Option<String>,
    #[serde(rename = "toDate")]
    _to_date: Option<String>,
    #[serde(rename = "resourceId")]
    resource_id: Option<String>,
    #[serde(rename = "status")]
    _status: Option<String>,
    #[serde(rename = "summary")]
    _summary: Option<String>,
    run_id: Option<String>,
}

pub(super) fn workflow_map() -> Value {
    let mut workflows = serde_json::Map::new();
    for (id, step_ids) in PROCESSORS {
        let mut steps = serde_json::Map::new();
        let mut graph = Vec::with_capacity(step_ids.len());
        for &step_id in step_ids {
            let step = json!({"id":step_id,"component":"PROCESSOR","canSuspend":false});
            graph.push(json!({"type":"step","step":step}));
            steps.insert(step_id.to_owned(), step);
        }
        workflows.insert(id.to_owned(), json!({
            "name":id,"origin":"code","isProcessorWorkflow":true,
            "steps":steps,"allSteps":steps,"stepGraph":graph,
            "options":{"validateInputs":false,"emitStepEvents":true,"localCancellationOnly":true}
        }));
    }
    Value::Object(workflows)
}

pub(super) fn workflow_is_registered(workflow_id: &str) -> bool {
    is_processor_workflow(workflow_id)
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

fn create_run_body(bytes: &[u8], headers: &HeaderMap) -> Result<Option<String>, Response> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let body = serde_json::from_slice::<Value>(bytes)
        .map_err(|_| invalid_body("body", "Invalid JSON", headers))?;
    let object = body
        .as_object()
        .ok_or_else(|| invalid_body("root", "Invalid input: expected object", headers))?;
    let resource_id = match object.get("resourceId") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(value) => {
            return Err(invalid_body(
                "resourceId",
                &format!(
                    "Invalid input: expected string, received {}",
                    super::builder::received_type(Some(value))
                ),
                headers,
            ));
        }
    };
    if let Some(value) = object.get("disableScorers")
        && !value.is_boolean()
    {
        return Err(invalid_body(
            "disableScorers",
            &format!(
                "Invalid input: expected boolean, received {}",
                super::builder::received_type(Some(value))
            ),
            headers,
        ));
    }
    Ok(resource_id)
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

fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    health::add_cors(headers, response.headers_mut());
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

pub(super) fn requested_resource_id(uri: &axum::http::Uri) -> Option<String> {
    Query::<RunQuery>::try_from_uri(uri)
        .ok()
        .and_then(|Query(params)| params.resource_id)
}

pub(super) async fn resource_for_run(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    project_id: &str,
    requested_resource_id: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<Option<String>>, Response> {
    let stored = sqlx::query_scalar::<_, Option<String>>(
        "SELECT \"resourceId\" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 AND project_id = $3",
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Error getting workflow run", headers))?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    if stored
        .as_deref()
        .zip(requested_resource_id)
        .is_some_and(|(stored, requested)| stored != requested)
    {
        return Err(error(
            StatusCode::FORBIDDEN,
            "Access denied: workflow run belongs to a different resource",
            headers,
        ));
    }
    Ok(Some(stored))
}

async fn cancel_workflow_run(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    project_id: &str,
    resource_id: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    match cancel_v2_workflow_run(
        pool,
        workflow_id,
        run_id,
        WorkflowRunResourceScope::Project {
            project_id,
            resource_id,
        },
    )
    .await
    {
        Ok(CancelV2WorkflowRunOutcome::Canceled) => native_json(
            StatusCode::OK,
            json!({"message":"Workflow run cancelled"}),
            headers,
        ),
        Ok(CancelV2WorkflowRunOutcome::Preserved) => native_json(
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

fn owner_conflict(headers: &HeaderMap) -> Response {
    error(
        StatusCode::CONFLICT,
        "Workflow run is currently owned by another executor",
        headers,
    )
}

pub(super) fn run_state_conflict(
    route: &str,
    status: Option<&str>,
    headers: &HeaderMap,
) -> Option<Response> {
    match (route, status) {
        ("time-travel" | "time-travel-stream", Some("running" | "waiting")) => Some(native_json(
            StatusCode::CONFLICT,
            json!({
                "code":"WORKFLOW_TIME_TRAVEL_RUN_RUNNING",
                "error":"This workflow run is still running, cannot time travel"
            }),
            headers,
        )),
        ("restart", Some("suspended" | "canceled" | "bailed")) => Some(native_json(
            StatusCode::OK,
            json!({"message":"Workflow run restarted"}),
            headers,
        )),
        _ => None,
    }
}

const BULK_RESTART_MESSAGE: &str = "All active workflow runs restarted";
const BULK_RESTART_SWEEP_SLOTS: usize = 4;
static BULK_RESTART_SWEEPS: LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(BULK_RESTART_SWEEP_SLOTS)));

async fn bulk_restart(
    storage: &ProjectReads,
    workflow_id: &str,
    workflow: &Value,
    background: bool,
    project_id: &str,
    headers: &HeaderMap,
) -> Response {
    if background {
        match spawn_bulk_restart_sweep(storage, workflow_id, workflow, project_id) {
            Some(true) => return native_json(
                StatusCode::OK,
                json!({"message": BULK_RESTART_MESSAGE}),
                headers,
            ),
            Some(false) => {}
            None => return error(StatusCode::SERVICE_UNAVAILABLE, "Server stopping", headers),
        }
    }
    if let Err(cause) = bulk_restart_sweep(storage, workflow_id, workflow, project_id).await {
        tracing::warn!(%cause, workflow_id, "Could not list active workflow runs for bulk restart");
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error restarting workflow",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"message": BULK_RESTART_MESSAGE}),
        headers,
    )
}

async fn bulk_restart_sweep(
    storage: &ProjectReads,
    workflow_id: &str,
    workflow: &Value,
    project_id: &str,
) -> Result<(), String> {
    if is_processor_workflow(workflow_id) {
        return execution::bulk_restart_sweep(&storage.pool, workflow_id, workflow, project_id)
            .await
            .map_err(|cause| cause.to_string());
    }
    let last = sqlx::query_scalar::<_, Option<String>>(
        "SELECT max(run_id) FROM public.scarlett_workflow_runs
         WHERE workflow_name = $1 AND status IN ('running','waiting') AND project_id = $2
           AND header ->> 'scarlettEngine' = 'scarlett-v1'",
    )
    .bind(workflow_id)
    .bind(project_id)
    .fetch_one(&storage.pool)
    .await
    .map_err(|cause| cause.to_string())?;
    let Some(last) = last else {
        return Ok(());
    };
    let mut after: Option<String> = None;
    loop {
        let run_ids = sqlx::query_scalar::<_, String>(
            "SELECT run_id FROM public.scarlett_workflow_runs
             WHERE workflow_name = $1 AND status IN ('running','waiting') AND project_id = $4
               AND header ->> 'scarlettEngine' = 'scarlett-v1'
               AND ($2::text IS NULL OR run_id > $2) AND run_id <= $3
             ORDER BY run_id LIMIT 256",
        )
        .bind(workflow_id)
        .bind(after.as_deref())
        .bind(&last)
        .bind(project_id)
        .fetch_all(&storage.pool)
        .await
        .map_err(|cause| cause.to_string())?;
        if run_ids.is_empty() {
            break;
        }
        let page_end = run_ids.last().cloned();
        use futures_util::StreamExt as _;
        let mut recoveries = futures_util::stream::iter(run_ids)
            .map(|run_id| async move {
                let result = dynamic::recovery::recover_one(storage, workflow_id, &run_id).await;
                (run_id, result)
            })
            .buffer_unordered(BULK_RESTART_SWEEP_SLOTS);
        while let Some((run_id, result)) = recoveries.next().await {
            if let Err(cause) = result {
                tracing::warn!(%cause, workflow_id, %run_id, "Skipped native workflow run during bulk restart");
            }
        }
        after = page_end;
        if after.as_deref() == Some(last.as_str()) {
            break;
        }
    }
    Ok(())
}

fn spawn_bulk_restart_sweep(
    storage: &ProjectReads,
    workflow_id: &str,
    workflow: &Value,
    project_id: &str,
) -> Option<bool> {
    let Ok(permit) = BULK_RESTART_SWEEPS.clone().try_acquire_owned() else {
        return Some(false);
    };
    let storage = storage.clone();
    let workflow_id = workflow_id.to_owned();
    let workflow = workflow.clone();
    let project_id = project_id.to_owned();
    crate::units::background_tasks::try_spawn(async move {
        let _permit = permit;
        if let Err(cause) =
            bulk_restart_sweep(&storage, &workflow_id, &workflow, &project_id).await
        {
            tracing::warn!(%cause, workflow_id, "Could not list active workflow runs for bulk restart");
        }
    }).map(|_| true)
}

async fn create_run(
    pool: &PgPool,
    workflow_id: &str,
    workflow: &Value,
    requested_run_id: Option<&str>,
    resource_id: Option<&str>,
    project_id: &str,
    headers: &HeaderMap,
) -> Response {
    let generated;
    let run_id = if let Some(run_id) = requested_run_id.filter(|id| !id.is_empty()) {
        run_id
    } else {
        generated = uuid::Uuid::new_v4().to_string();
        &generated
    };
    let run = MountedRun {
        pool,
        workflow_id,
        workflow,
        run_id,
        project_id: Some(project_id),
    };
    match persist_prepared_run(run, resource_id).await {
        Ok(()) => native_json(StatusCode::OK, json!({"runId":run_id}), headers),
        Err(execution::StartError::StartState(message)) => {
            error(StatusCode::BAD_REQUEST, &message, headers)
        }
        Err(cause @ execution::StartError::EnginePinnedReplay) => {
            error(StatusCode::CONFLICT, &cause.to_string(), headers)
        }
        Err(cause) => {
            tracing::warn!(%cause, "Could not create workflow run");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Error creating workflow run",
                headers,
            )
        }
    }
}

pub(super) struct WorkflowRunStart<'a> {
    pub(super) workflow_id: &'a str,
    pub(super) run_id: &'a str,
    pub(super) input_data: Option<Value>,
    pub(super) initial_state: Option<Value>,
    pub(super) request_context: Option<Value>,
    pub(super) resource_id: Option<&'a str>,
    pub(super) project_id: Option<&'a str>,
    pub(super) schedule_trigger: Option<Value>,
}

pub(super) const INPUT_PROCESSOR_STEP_IDS: [&str; 9] = [
    "processor:task-state",
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:scarlettcode-account-start-notice",
];
pub(super) const OUTPUT_PROCESSOR_STEP_IDS: [&str; 2] = [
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

pub(super) const PROCESSORS: [(&str, &[&str]); 2] = [
    ("code-agent-input-processor", &INPUT_PROCESSOR_STEP_IDS),
    ("code-agent-output-processor", &OUTPUT_PROCESSOR_STEP_IDS),
];

pub(super) fn is_processor_workflow(workflow_id: &str) -> bool {
    PROCESSORS.iter().any(|(id, _)| *id == workflow_id)
}

pub(super) fn reserved_workflow_id(id: &str) -> bool {
    is_processor_workflow(id) || super::builder::reserved_workflow_id(id)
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
            "domain": "SCARLETT_WORKFLOW",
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
                json!({"role":"system", "content":super::scarlett_task_state::INPUT_NOTICE}),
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

pub(super) fn run_processor_steps<'a>(
    workflow_id: &str,
    step_ids: &[&'a str],
    input: Option<Value>,
    now: impl FnMut() -> i64,
) -> scarlett_runtime::workflow::engine::StepRun<'a> {
    scarlett_runtime::workflow::engine::run_steps(step_ids, input, now, |step_id, input| {
        processor_output(workflow_id, step_id, input)
    })
}

fn processor_run(workflow_id: &str, run_id: &str, input: Option<Value>) -> Value {
    let step_ids: &[&str] = match workflow_id {
        "code-agent-input-processor" => &INPUT_PROCESSOR_STEP_IDS,
        "code-agent-output-processor" => &OUTPUT_PROCESSOR_STEP_IDS,
        _ => &["processor:task-state"],
    };
    let run = run_processor_steps(workflow_id, step_ids, input, || {
        Utc::now().timestamp_millis()
    });
    scarlett_runtime::workflow::engine::response(run_id, run)
}

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request
        .uri()
        .path()
        .strip_prefix("/api/workflows")
        .map(str::to_owned);
    let segments = path
        .as_deref()
        .into_iter()
        .flat_map(|path| path.split('/'))
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let is_list = request.method() == Method::GET && matches!(segments.as_slice(), [_, "runs"]);
    let is_detail =
        request.method() == Method::GET && matches!(segments.as_slice(), [_, "runs", _]);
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
    if !local_auth_host(&request) || !catalog_routes::local_origin(headers) {
        return error(StatusCode::UNAUTHORIZED, "unauthorized", headers);
    }
    if request.method() == Method::POST
        && let [id, route @ ("resume" | "resume-async" | "resume-no-wait" | "resume-stream")] = segments.as_slice()
        && run_detail::decode_segment(id) == "workflow-builder"
    {
        let (parts, body) = request.into_parts();
        let Ok(bytes) = to_bytes(body, 4_718_592).await else {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large", headers);
        };
        return super::builder::actions::handle(
            storage, Request::from_parts(parts, axum::body::Body::empty()),
            &bytes, "workflow-builder", route,
        ).await;
    }
    let mut workflows = workflow_map();
    if path.is_none() {
        return error(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    if request.method() == Method::POST && segments.as_slice() == ["events"] {
        return execution::events::receive(&storage.pool, &workflows, request, headers).await;
    }
    if request.method() == Method::GET {
        let scope = match StoredScope::resolve_for(&request, &storage.pool).await {
            Ok(scope) => scope,
            Err(response) => return response,
        };
        let result = catalog::resolve_read(&storage.pool, &scope, workflows, &segments).await;
        workflows = match result {
            Ok(workflows) => workflows,
            Err(cause) => {
                tracing::error!(%cause, "workflow discovery failed");
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Error getting workflows",
                    headers,
                );
            }
        };
    }
    if is_list && let [workflow_id, "runs"] = segments.as_slice() {
        use super::builder::run_list;

        let query = request.uri().query().unwrap_or_default();
        let params = match run_list::parse(query, headers) {
            Ok(params) => params,
            Err(response) => return response,
        };
        let page = match params.pagination(headers) {
            Ok(page) => page,
            Err(response) => return response,
        };
        let workflow_id = run_detail::decode_segment(workflow_id);
        if workflows.get(workflow_id.as_ref()).is_none() {
            return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
        }
        let project = match project_scope::resolve(&storage.pool, headers).await {
            Ok(project) => project,
            Err(response) => return response,
        };
        return run_list::read(
            &storage.pool,
            &workflow_id,
            params,
            page,
            &project.project_id.to_string(),
            headers,
        )
        .await;
    }
    if request.method() == Method::GET && segments.as_slice() == ["run-counts"] {
        let workflow_ids = workflows
            .as_object()
            .into_iter()
            .flat_map(|all| all.keys())
            .cloned()
            .collect::<Vec<_>>();
        // Startup imports older snapshots, so use the same journal as run list and detail.
        let project = match project_scope::resolve(&storage.pool, headers).await {
            Ok(project) => project,
            Err(response) => return response,
        };
        let project_id = project.project_id.to_string();
        let rows = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut tx = storage
                .pool
                .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .await?;
            sqlx::query(
                "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true)
                 FROM pg_settings WHERE name = 'statement_timeout'",
            )
            .execute(&mut *tx)
            .await?;
            let counts = sqlx::query_as::<_, (String, i64, i64)>(
                "SELECT workflow_name, COUNT(*) FILTER (WHERE status IN ('running','waiting')),
                        COUNT(*) FILTER (WHERE status = 'suspended')
                 FROM public.scarlett_workflow_runs WHERE workflow_name = ANY($1) AND project_id = $2
                 GROUP BY workflow_name",
            )
            .bind(&workflow_ids)
            .bind(&project_id)
            .fetch_all(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(counts)
        })
        .await;
        let budget_error = || {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Workflow run counts exceed the read budget",
                headers,
            )
        };
        let rows = match rows {
            Ok(Ok(rows)) => rows,
            Err(_) => return budget_error(),
            Ok(Err(sqlx::Error::Database(e))) if e.code().as_deref() == Some("57014") => {
                return budget_error();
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
        if let Some(raw_id) = segments.first() {
            let decoded = run_detail::decode_segment(raw_id);
            let workflow_id = decoded.as_ref();
            let definition;
            let workflow = if let Some(registered) = workflows.get(workflow_id) {
                registered
            } else {
                let scope = match StoredScope::resolve_for(&request, &storage.pool).await {
                    Ok(scope) => scope,
                    Err(response) => return response,
                };
                if reserved_workflow_id(workflow_id) {
                    return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
                }
                match (request.method(), segments.as_slice()) {
                    (&Method::POST, [_, route @ ("start" | "start-async" | "stream" | "stream-legacy")]) => {
                        definition = match dynamic::lookup(&storage, &scope, workflow_id, headers).await {
                            Ok(saved) => saved,
                            Err(response) => return response,
                        };
                        return dynamic::handle(
                            &storage,
                            &scope,
                            workflow_id,
                            &definition,
                            params.run_id.as_deref(),
                            route,
                            request,
                            headers,
                        )
                        .await;
                    }
                    (&Method::POST, [_, route @ ("time-travel" | "time-travel-stream" | "time-travel-async" | "resume" | "resume-stream" | "resume-async" | "resume-no-wait")]) => {
                        return dynamic::timetravel::handle(
                            &storage, &scope, workflow_id, params.run_id.as_deref(), route, request, headers,
                        ).await;
                    }
                    (&Method::POST, [_, route @ ("restart" | "restart-async")]) => {
                        return dynamic::restart::handle(
                            &storage,
                            &scope,
                            workflow_id,
                            params.run_id.as_deref(),
                            route,
                            request,
                            headers,
                        )
                        .await;
                    }
                    (&Method::POST, [_, "create-run" | "observe" | "observe-stream-legacy"])
                    | (
                        &Method::POST,
                        [
                            _,
                            "restart-all-active-workflow-runs"
                            | "restart-all-active-workflow-runs-async",
                        ],
                    )
                    | (&Method::POST, [_, "runs", _, "steps", "execute"])
                    | (&Method::POST, [_, "runs", _, "cancel"])
                    | (&Method::DELETE, [_, "runs", _]) => {
                        definition = match dynamic::lookup(&storage, &scope, workflow_id, headers).await {
                            Ok(saved) => saved,
                            Err(response) => return response,
                        };
                        &definition
                    },
                    _ => return plain_not_found(headers),
                }
            };
            if request.method() == Method::POST
                && let [_, "runs", run_id, "steps", "execute"] = segments.as_slice()
            {
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                return dynamic::remote::handle(
                    &storage,
                    workflow_id,
                    &run_detail::decode_segment(run_id),
                    &project.project_id.to_string(),
                    request,
                    headers,
                )
                .await;
            }
            if request.method() == Method::POST
                && let [_, route @ ("start" | "start-async")] = segments.as_slice()
            {
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                let project_id = project.project_id.to_string();
                if *route == "start-async" {
                    return handle_start_async(
                        &storage.pool,
                        workflow_id,
                        workflow,
                        params.run_id.as_deref(),
                        &project_id,
                        request,
                        headers,
                    )
                    .await;
                }
                return handle_start(
                    &storage.pool,
                    workflow_id,
                    workflow,
                    params.run_id.as_deref(),
                    &project_id,
                    request,
                    headers,
                )
                .await;
            }
            if request.method() == Method::POST
                && segments.len() == 2
                && matches!(
                    segments.get(1),
                    Some(&"restart-all-active-workflow-runs")
                        | Some(&"restart-all-active-workflow-runs-async")
                )
            {
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                return bulk_restart(
                    &storage,
                    workflow_id,
                    workflow,
                    segments.get(1) == Some(&"restart-all-active-workflow-runs"),
                    &project.project_id.to_string(),
                    headers,
                )
                .await;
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
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                let resource_id = match create_run_body(&bytes, headers) {
                    Ok(resource_id) => resource_id,
                    Err(response) => return response,
                };
                return create_run(
                    &storage.pool,
                    workflow_id,
                    workflow,
                    params.run_id.as_deref(),
                    resource_id.as_deref(),
                    &project.project_id.to_string(),
                    headers,
                )
                .await;
            }
            if request.method() == Method::POST
                && let [
                    _,
                    route @ ("stream" | "stream-legacy" | "observe-stream-legacy"
                    | "resume" | "observe" | "restart" | "time-travel"
                    | "time-travel-stream" | "restart-async" | "resume-async"
                    | "resume-no-wait" | "resume-stream" | "time-travel-async"),
                ] = segments.as_slice()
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
                if matches!(*route, "stream" | "stream-legacy") {
                    let project = match project_scope::resolve(&storage.pool, headers).await {
                        Ok(project) => project,
                        Err(response) => return response,
                    };
                    let project_id = project.project_id.to_string();
                    let run = MountedRun {
                        pool: &storage.pool,
                        workflow_id,
                        workflow,
                        run_id,
                        project_id: Some(&project_id),
                    };
                    return handle_stream(run, request, headers).await;
                }
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                let project_id = project.project_id.to_string();
                let run = MountedRun {
                    pool: &storage.pool,
                    workflow_id,
                    workflow,
                    run_id,
                    project_id: Some(&project_id),
                };
                let route = *route;
                if matches!(route, "observe" | "observe-stream-legacy") {
                    let offset = match params.offset.as_deref().map(str::trim) {
                        None | Some("") => 0,
                        Some(value) => match value.parse::<usize>() {
                            Ok(index) => index,
                            Err(_) => {
                                return invalid_query(
                                    "offset",
                                    "Expected a non-negative event index",
                                    headers,
                                );
                            }
                        },
                    };
                    if route == "observe-stream-legacy" {
                        return follow::observe(run, offset, true, headers).await;
                    }
                    return follow::observe_v2_run(run, offset, headers).await;
                }
                return handle_replay(run, route, request, headers).await;
            }
            if request.method() == Method::DELETE
                && let [_, "runs", run_id] = segments.as_slice()
            {
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                let run_id = run_detail::decode_segment(run_id);
                let project_id = project.project_id.to_string();
                let resource_id = match resource_for_run(
                    &storage.pool,
                    workflow_id,
                    &run_id,
                    &project_id,
                    params.resource_id.as_deref(),
                    headers,
                )
                .await
                {
                    Ok(Some(scope)) => scope,
                    Ok(None) => {
                        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
                    }
                    Err(response) => return response,
                };
                return match delete_v2_workflow_run(
                    &storage.pool,
                    workflow_id,
                    &run_id,
                    WorkflowRunResourceScope::Project {
                        project_id: &project_id,
                        resource_id: resource_id.as_deref(),
                    },
                )
                .await
                {
                    Ok(true) => native_json(
                        StatusCode::OK,
                        json!({"message":"Workflow run deleted"}),
                        headers,
                    ),
                    Ok(false) => error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                    Err(WorkflowLifecycleError::ActiveOwner { .. }) => owner_conflict(headers),
                    Err(WorkflowLifecycleError::SharedLineage { .. }) => error(
                        StatusCode::CONFLICT,
                        "Workflow run is retained because other runs depend on its state",
                        headers,
                    ),
                    Err(cause) => {
                        tracing::warn!(%cause, "Could not delete workflow run");
                        error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Error deleting workflow run",
                            headers,
                        )
                    }
                };
            }
            if request.method() == Method::POST
                && let [_, "runs", run_id, "cancel"] = segments.as_slice()
            {
                let project = match project_scope::resolve(&storage.pool, headers).await {
                    Ok(project) => project,
                    Err(response) => return response,
                };
                let run_id = run_detail::decode_segment(run_id);
                let project_id = project.project_id.to_string();
                let resource_id = match resource_for_run(
                    &storage.pool,
                    workflow_id,
                    &run_id,
                    &project_id,
                    params.resource_id.as_deref(),
                    headers,
                )
                .await
                {
                    Ok(Some(scope)) => scope,
                    Ok(None) => {
                        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
                    }
                    Err(response) => return response,
                };
                return cancel_workflow_run(
                    &storage.pool,
                    workflow_id,
                    &run_id,
                    &project_id,
                    resource_id.as_deref(),
                    headers,
                )
                .await;
            }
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
        [workflow_id] => match workflows.get(run_detail::decode_segment(workflow_id).as_ref()) {
            Some(info) => native_json(StatusCode::OK, info.clone(), headers),
            None => error(StatusCode::NOT_FOUND, "Workflow not found", headers),
        },
        [workflow_id, "runs", run_id] => {
            let project = match project_scope::resolve(&storage.pool, headers).await {
                Ok(project) => project,
                Err(response) => return response,
            };
            let fields = match run_detail::fields(request.uri().query(), headers) {
                Ok(fields) => fields,
                Err(response) => return response,
            };
            let workflow_id = run_detail::decode_segment(workflow_id);
            if workflows.get(workflow_id.as_ref()).is_none() {
                return error(StatusCode::NOT_FOUND, "Workflow not found", headers);
            }
            let run_id = run_detail::decode_segment(run_id);
            let project_id = project.project_id.to_string();
            let resource_id = match resource_for_run(
                &storage.pool,
                &workflow_id,
                &run_id,
                &project_id,
                params.resource_id.as_deref(),
                headers,
            )
            .await
            {
                Ok(Some(scope)) => scope,
                Ok(None) => return error(StatusCode::NOT_FOUND, "Workflow run not found", headers),
                Err(response) => return response,
            };
            run_detail::read(
                &storage.pool,
                &workflow_id,
                &run_id,
                fields,
                "Error getting workflow run",
                &project_id,
                resource_id.as_deref(),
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
#[path = "workflows-async-tests.rs"]
mod async_tests;
#[cfg(test)]
#[path = "workflows-bulk-restart-tests.rs"]
mod bulk_restart_tests;
#[cfg(test)]
#[path = "workflows-cancel-tests.rs"]
mod cancel_tests;
#[cfg(test)]
#[path = "workflows-start-tests.rs"]
mod start_tests;
#[cfg(test)]
#[path = "workflow-timetravel-tests.rs"]
mod timetravel_tests;
#[cfg(test)]
mod processor_tests {
    use serde_json::json;

    use super::processor_output;

    #[test]
    fn failed_processor_run_retains_input_and_failure_timestamps() {
        let input = json!({"phase":"input","messages":[],"messageList":{}});
        let body = super::processor_run("code-agent-input-processor", "failed-input", Some(input.clone()));
        assert_eq!(body["status"], "failed");
        assert_eq!(body["input"], input);
        assert_eq!(body["error"]["message"], "checkedMessageList.makeMessageSourceChecker is not a function");
        let path = body["stepExecutionPath"].as_array().expect("executed path");
        assert_eq!(path.len(), 1);
        let step = &body["steps"][path[0].as_str().expect("step identifier")];
        assert_eq!(step["status"], "failed");
        assert_eq!(step["error"], body["error"]);
        let started = step["startedAt"].as_i64().expect("failure start time");
        let ended = step["endedAt"].as_i64().expect("failure end time");
        assert!(started > 0);
        assert!(ended >= started);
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
