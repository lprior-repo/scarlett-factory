use axum::{
    extract::{Extension, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use scarlett_runtime::pg::{
    workflow_lifecycle::{
        CancelV2WorkflowRunOutcome, WorkflowLifecycleError, WorkflowRunResourceScope,
        cancel_v2_workflow_run_in_tx,
    },
    workflow_run_checkpoints::{
        RunWriteFence, WorkflowRunCheckpointRequest, WorkflowRunCheckpointResult,
        lock_workflow_run_checkpoint, write_workflow_run_checkpoint_in_tx,
    },
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use std::sync::LazyLock;

use super::{
    Original, ProjectReads, factory_health,
    factory_scarlett_api_workflows::project_scope,
    factory_scarlett_api_workflows::{NATIVE_ORIGIN, run_detail},
    native_json, native_raw_json,
};

#[path = "factory-scarlett-api-builder/actions.rs"]
mod actions;
#[path = "factory-scarlett-api-builder/planning.rs"]
pub(super) mod planning;
#[path = "factory-scarlett-api-builder-run-list.rs"]
pub(super) mod run_list;

const ACTIONS: [&str; 2] = ["merge-template", "workflow-builder"];
pub(super) const TEMPLATE_OWNER: &str = "__scarlettTemplateOwner";
const MARKER: &str = "__scarlettNativeWorkflowBuilder";
const CREATE_RUN_ERROR: &str = "Error creating workflow run";
const CANCEL_RUN_ERROR: &str = "Error canceling workflow run";
const MISSING: Failure = Failure(StatusCode::NOT_FOUND, "Workflow run not found");
const STORE_ERROR: Failure = Failure(
    StatusCode::INTERNAL_SERVER_ERROR,
    "Error persisting workflow run",
);
const PROJECT_CONFLICT: Failure = Failure(
    StatusCode::CONFLICT,
    "Workflow run ID is unavailable",
);

#[derive(Debug, Clone, Copy)]
struct Failure(StatusCode, &'static str);

impl Failure {
    fn response(self, headers: &HeaderMap) -> Response {
        native_json(self.0, json!({"error":self.1}), headers)
    }
}

pub(super) fn reserved_workflow_id(id: &str) -> bool {
    ACTIONS.contains(&id) || ACTIONS.iter().any(|action| action_workflow(action) == id)
}

fn builder_graph(workflow: &str) -> Option<&'static Value> {
    fn step(id: &str, can_suspend: bool) -> Value {
        json!({"type":"step","step":{"id":id,"canSuspend":can_suspend}})
    }
    fn mapping(workflow: &str, index: usize) -> Value {
        json!({"type":"mapping","id":format!("mapping_{workflow}_{index}")})
    }
    static BUILDER: LazyLock<Value> = LazyLock::new(|| {
        Value::Array(vec![
            step("workflow-discovery", false),
            step("project-discovery", false),
            step("workflow-research", false),
            mapping("workflow-builder", 0),
            json!({"type":"loop","step":{
                "type":"workflow","id":"planning-and-approval","workflowId":"planning-and-approval",
                "serializedStepFlow":[{"type":"loop","step":step("planning-iteration", true)}]
            }}),
            mapping("workflow-builder", 1),
            step("task-execution", true),
        ])
    });
    static TEMPLATE: LazyLock<Value> = LazyLock::new(|| {
        let stages = [
            step("clone-template", false),
            json!({"type":"parallel","steps":[step("analyze-package", false),step("discover-units", false)]}),
            step("order-units", false),
            step("prepare-branch", false),
            step("package-merge", false),
            step("install", false),
            step("programmatic-file-copy", false),
            step("intelligent-merge", false),
            step("validation-and-fix", false),
        ];
        Value::Array(
            stages
                .into_iter()
                .enumerate()
                .flat_map(|(index, stage)| [stage, mapping("agent-builder-template", index)])
                .collect(),
        )
    });
    match workflow {
        "workflow-builder" => Some(&BUILDER),
        "agent-builder-template" => Some(&TEMPLATE),
        _ => None,
    }
}

struct BuilderCheckpoint {
    header: Value,
    resource_id: Option<String>,
    project_id: Option<String>,
    version: WorkflowRunCheckpointResult,
}

async fn locked_checkpoint(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    id: &str,
    template_owner: Option<&str>,
    project_id: Option<&str>,
    requested_resource_id: Option<&str>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<Option<BuilderCheckpoint>, Failure> {
    lock_workflow_run_checkpoint(tx, workflow, id, fence)
        .await
        .map_err(|_| STORE_ERROR)?;
    let row = sqlx::query_as::<_, (Value, String, Option<String>, Option<String>, i32, String)>(
        r#"SELECT header, status, "resourceId", project_id, "lastSeq", "runToken"
           FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"#,
    )
    .bind(workflow)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORE_ERROR)?;
    let Some((header, status, resource_id, stored_project_id, last_seq, run_token)) = row else {
        return Ok(None);
    };
    if project_id.is_some_and(|project| stored_project_id.as_deref() != Some(project)) {
        return Ok(None);
    }
    let resource_mismatch = Failure(
        StatusCode::FORBIDDEN,
        "Access denied: workflow run belongs to a different resource",
    );
    if resource_id
        .as_deref()
        .zip(requested_resource_id)
        .is_some_and(|(stored, requested)| stored != requested)
    {
        return Err(resource_mismatch);
    }
    let owned = match workflow {
        "agent-builder-template" => {
            template_owner.is_some_and(|owner| header[TEMPLATE_OWNER] == owner)
                && header.get(MARKER).is_none()
        }
        "workflow-builder" => {
            header.get(TEMPLATE_OWNER).is_none()
                && match status.as_str() {
                    "pending" => header.get(MARKER).is_none(),
                    "canceled" if header.get(MARKER).is_none() => true,
                    _ => header[MARKER].is_string(),
                }
        }
        _ => false,
    };
    if !owned
        || header["runId"] != id
        || header["status"] != status
        || header.get("scarlettEngine").is_some()
        || header.get("scarlettDigest").is_some()
        || header.get(NATIVE_ORIGIN).is_some()
        || header.get("__scarlettDisplacedNativeHistory").is_some()
        || (status == "pending"
            && (header.get("stepExecutionPath").is_some()
                || header.get("requestContext").is_some()))
        || header.get("serializedStepGraph") != builder_graph(workflow)
    {
        return Err(MISSING);
    }
    Ok(Some(BuilderCheckpoint {
        header,
        resource_id,
        project_id: stored_project_id,
        version: WorkflowRunCheckpointResult {
            last_seq,
            run_token,
        },
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateRunQuery {
    run_id: Option<String>,
}

fn invalid_query(field: &str) -> Value {
    json!({
        "error": "Invalid query parameters",
        "issues": [{
            "field": field,
            "message": "Invalid input: expected string, received undefined"
        }]
    })
}

fn duplicate_run_id_issue() -> Value {
    json!({
        "error": "Invalid query parameters",
        "issues": [{
            "field": "runId",
            "message": "Invalid input: expected string, received array"
        }]
    })
}

fn invalid_body(field: &str, message: &str) -> Value {
    json!({
        "error": "Invalid request body",
        "issues": [{"field": field, "message": format!("Invalid input: {message}")}]
    })
}

pub(super) fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    factory_health::add_cors(headers, response.headers_mut());
    response
}

fn decode_segment(segment: &str) -> String {
    crate::factory_spa::percent_decode(segment)
        .map_or_else(|| segment.to_owned(), std::borrow::Cow::into_owned)
}

fn action_workflow(action: &str) -> &str {
    match action {
        "merge-template" => "agent-builder-template",
        _ => action,
    }
}

fn action_error(path: &str) -> Option<Value> {
    let mut segments = path.split('/');
    let action = decode_segment(segments.nth(3)?);
    if ACTIONS.contains(&action.as_str()) {
        return None;
    }
    let detailed = segments.next().is_none();
    Some(json!({
        "error": if detailed {
            format!("Invalid agent-builder action: {action}. Valid actions are: merge-template, workflow-builder")
        } else {
            format!("Invalid agent-builder action: {action}")
        }
    }))
}

fn query_value(query: &str, name: &str) -> Option<Value> {
    let mut values = form_urlencoded::parse(query.as_bytes())
        .filter_map(|(key, value)| (key == name).then_some(value));
    let first = values.next()?;
    match values.next() {
        Some(second) => {
            let mut all = vec![
                Value::String(first.into_owned()),
                Value::String(second.into_owned()),
            ];
            all.extend(values.map(|value| Value::String(value.into_owned())));
            Some(Value::Array(all))
        }
        None => Some(Value::String(first.into_owned())),
    }
}

pub(super) fn received_type(value: Option<&Value>) -> &'static str {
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

fn string_issue(field: &str, value: Option<&Value>) -> Option<Value> {
    if value.is_some_and(Value::is_string) {
        return None;
    }
    Some(json!({
        "field": field,
        "message": format!("Invalid input: expected string, received {}", received_type(value))
    }))
}

fn number_value(value: &Value) -> f64 {
    match value {
        Value::String(text) => super::factory_js_text::js_number(Some(text)),
        Value::Array(values) => {
            if values.is_empty() {
                return 0.0;
            }
            if values.len() == 1 {
                return match values.first() {
                    Some(Value::String(text)) => super::factory_js_text::js_number(Some(text)),
                    Some(Value::Null) => 0.0,
                    Some(_) | None => f64::NAN,
                };
            }
            f64::NAN
        }
        Value::Null => 0.0,
        Value::Bool(false) => 0.0,
        Value::Bool(true) => 1.0,
        Value::Number(number) => number.as_f64().map_or(f64::NAN, |number| number),
        Value::Object(_) => f64::NAN,
    }
}

fn numeric_query_issues(
    field: &str,
    value: Option<&Value>,
    min: f64,
    max: Option<f64>,
) -> Vec<Value> {
    let Some(value) = value else {
        return Vec::new();
    };
    let number = number_value(value);
    let mut issues = Vec::new();
    if number.is_nan() {
        issues.push(json!({
            "field": field,
            "message": "Invalid input: expected number, received NaN"
        }));
        return issues;
    }
    if number.is_infinite() {
        let received = if number.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        };
        issues.push(json!({
            "field": field,
            "message": format!("Invalid input: expected number, received {received}")
        }));
        return issues;
    }
    if number.fract() != 0.0 {
        issues.push(json!({
            "field": field,
            "message": "Invalid input: expected int, received number"
        }));
    }
    if number.is_finite() && number.fract() == 0.0 && number.abs() > 9_007_199_254_740_991.0 {
        let message = if number.is_sign_negative() {
            "Too small: expected int to be >=-9007199254740991"
        } else {
            "Too big: expected int to be <=9007199254740991"
        };
        issues.push(json!({"field": field, "message": message}));
    }
    if number < min {
        issues.push(json!({
            "field": field,
            "message": format!("Too small: expected number to be >={min}")
        }));
    }
    if let Some(max) = max
        && number > max
    {
        issues.push(json!({
            "field": field,
            "message": format!("Too big: expected number to be <={max}")
        }));
    }
    issues
}

fn registry_query_issues(operation: &str, query: &str) -> Vec<Value> {
    let mut issues = Vec::new();
    match operation {
        "search" => {
            let q = query_value(query, "q");
            if let Some(issue) = string_issue("q", q.as_ref()) {
                issues.push(issue);
            }
            let limit = query_value(query, "limit");
            issues.extend(numeric_query_issues(
                "limit",
                limit.as_ref(),
                1.0,
                Some(100.0),
            ));
        }
        "popular" => {
            let limit = query_value(query, "limit");
            let offset = query_value(query, "offset");
            issues.extend(numeric_query_issues(
                "limit",
                limit.as_ref(),
                1.0,
                Some(100.0),
            ));
            issues.extend(numeric_query_issues("offset", offset.as_ref(), 0.0, None));
        }
        "preview" => {
            for field in ["owner", "repo", "path"] {
                let value = query_value(query, field);
                if let Some(issue) = string_issue(field, value.as_ref()) {
                    issues.push(issue);
                }
            }
        }
        _ => {}
    }
    issues
}

fn registry_body_issues(body: Option<&Value>) -> Vec<Value> {
    let Some(Value::Object(object)) = body else {
        return vec![json!({
            "field": "root",
            "message": format!("Invalid input: expected object, received {}", received_type(body))
        })];
    };
    let mut issues = Vec::new();
    for field in ["owner", "repo", "skillName"] {
        if let Some(issue) = string_issue(field, object.get(field)) {
            issues.push(issue);
        }
    }
    if let Some(visibility) = object.get("visibility")
        && !matches!(visibility.as_str(), Some("private" | "public"))
    {
        issues.push(json!({
            "field": "visibility",
            "message": "Invalid option: expected one of \"private\"|\"public\""
        }));
    }
    issues
}

async fn editor_registry(
    storage: &ProjectReads,
    request: Request,
    body_bytes: &[u8],
    is_json: bool,
) -> Response {
    use super::factory_scarlett_api_workspaces as workspaces;
    let enabled = workspaces::editor_registry_enabled(&request);
    let headers = request.headers();
    let path = request.uri().path();
    if request.method() == axum::http::Method::GET {
        if path == "/api/editor/builder/registries" {
            return native_json(
                StatusCode::OK,
                json!({"registries": [
                    {"id":"skills-sh","enabled":enabled,"label":"skills.sh"}
                ]}),
                headers,
            );
        }
        if path == "/api/editor/builder/infrastructure" {
            let mut body: Value = match serde_json::from_str(include_str!(concat!(
                env!("OUT_DIR"),
                "/factory-scarlett-api-builder-infrastructure.json"
            ))) {
                Ok(body) => body,
                Err(_) => return not_found(),
            };
            body["registries"]["skillsSh"]["enabled"] = json!(enabled);
            return native_json(StatusCode::OK, body, headers);
        }
    }
    let Some((id, operation)) = path
        .strip_prefix("/api/editor/builder/registries/")
        .and_then(|tail| tail.split_once('/'))
    else {
        return not_found();
    };
    let install = match (request.method().as_str(), operation) {
        ("POST", "install") => true,
        ("GET", "search" | "popular" | "preview") => false,
        _ => return not_found(),
    };
    let body = if !install || body_bytes.is_empty() {
        None
    } else if !is_json {
        Some(Value::String(
            String::from_utf8_lossy(body_bytes).into_owned(),
        ))
    } else {
        serde_json::from_slice::<Value>(body_bytes).ok()
    };
    let (label, issues) = if install {
        ("request body", registry_body_issues(body.as_ref()))
    } else {
        (
            "query parameters",
            registry_query_issues(operation, request.uri().query().unwrap_or_default()),
        )
    };
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Invalid {label}"),"issues":issues}),
            headers,
        );
    }
    if !enabled || decode_segment(id) != "skills-sh" {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Registry not found"}),
            headers,
        );
    }
    if !super::factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    match (request.method().as_str(), operation) {
        ("GET", "search") => workspaces::skills_sh_search_with_limit(request, Some(100.0)).await,
        ("GET", "popular") => workspaces::skills_sh_popular_with_limit(request, 100.0, false).await,
        ("GET", "preview") => workspaces::skills_sh_preview(request).await,
        ("POST", "install") => {
            super::factory_scarlett_api_stored_extra::import_skills_sh(
                &storage.pool,
                request,
                body.unwrap_or_default(),
            )
            .await
        }
        _ => not_found(),
    }
}

fn response_for(method: &str, path: &str, query: &str) -> Option<(StatusCode, Value)> {
    let query_has_run_id = form_urlencoded::parse(query.as_bytes()).any(|(key, _)| key == "runId");
    let action_id_path = path.starts_with("/api/agent-builder/");
    let action_segments = path.split('/').collect::<Vec<_>>();
    let action = action_segments
        .get(3)
        .map_or_else(String::new, |action| decode_segment(action));
    if action_id_path && !ACTIONS.contains(&action.as_str()) {
        let has_required_run_id = matches!(
            action_segments.get(4).copied(),
            Some(
                "stream"
                    | "stream-legacy"
                    | "start"
                    | "start-async"
                    | "observe"
                    | "observe-stream-legacy"
                    | "resume"
                    | "resume-async"
                    | "resume-no-wait"
                    | "resume-stream"
            )
        ) && action_segments.get(4) != Some(&"start-async");
        if has_required_run_id && !query_has_run_id {
            return Some((StatusCode::BAD_REQUEST, invalid_query("runId")));
        }
        return action_error(path).map(|error| (StatusCode::BAD_REQUEST, error));
    }
    match (method, path) {
        ("GET", "/api/agent-builder") => serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/factory-scarlett-api-builder-actions.json"
        )))
        .ok()
        .map(|body| (StatusCode::OK, body)),
        ("GET", "/api/editor/builder/settings") => Some((
            StatusCode::OK,
            json!({"enabled": false, "modelPolicy": {"active": false}}),
        )),
        ("GET", "/api/editor/workflow-builder/settings") => {
            Some((StatusCode::OK, json!({"enabled": false})))
        }
        ("POST", path) if path.starts_with("/api/agent-builder/") && path.ends_with("/stream") => {
            Some((StatusCode::BAD_REQUEST, invalid_query("runId")))
        }
        _ => None,
    }
}

async fn builder_create_run(
    pool: &PgPool,
    workflow_id: &str,
    requested_run_id: Option<&str>,
    resource_id: Option<&str>,
    owner: Option<&str>,
    project_id: &str,
    headers: &HeaderMap,
) -> Response {
    let run_id = requested_run_id
        .filter(|value| !value.is_empty())
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    let Some(graph) = builder_graph(workflow_id) else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":CREATE_RUN_ERROR}),
            headers,
        );
    };
    let result = async {
        let mut tx = pool.begin().await.map_err(|_| STORE_ERROR)?;
        if locked_checkpoint(
            &mut tx,
            workflow_id,
            &run_id,
            owner,
            Some(project_id),
            None,
            None,
        )
        .await?
        .is_none()
        {
            let foreign = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2)",
            )
            .bind(workflow_id)
            .bind(&run_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|_| STORE_ERROR)?;
            if foreign {
                return Err(PROJECT_CONFLICT);
            }
            let mut header = json!({
                "runId": run_id,
                "status": "pending",
                "activePaths": [],
                "serializedStepGraph": graph,
                "activeStepsPath": {},
                "suspendedPaths": {},
                "resumeLabels": {},
                "waitingPaths": {},
                "timestamp": chrono::Utc::now().timestamp_millis()
            });
            if let Some(owner) = owner {
                header[TEMPLATE_OWNER] = json!(owner);
            }
            let request = WorkflowRunCheckpointRequest {
                workflow_name: workflow_id,
                run_id: &run_id,
                resource_id,
                project_id: Some(project_id),
                thread_id: None,
                header: &header,
                steps: &Map::new(),
                state: None,
                state_base: None,
                state_patch: None,
                expected_status: None,
                fence: None,
            };
            write_workflow_run_checkpoint_in_tx(&mut tx, request)
                .await
                .map_err(|_| STORE_ERROR)?
                .ok_or(STORE_ERROR)?;
        }
        tx.commit().await.map_err(|_| STORE_ERROR)
    }
    .await;
    match result {
        Ok(()) => native_json(StatusCode::OK, json!({"runId": run_id}), headers),
        Err(Failure(StatusCode::INTERNAL_SERVER_ERROR, _)) => {
            Failure(StatusCode::INTERNAL_SERVER_ERROR, CREATE_RUN_ERROR).response(headers)
        }
        Err(error) => error.response(headers),
    }
}

async fn builder_cancel_run(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    template_owner: Option<&str>,
    project_id: &str,
    resource_id: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let result = async {
        let mut tx = pool.begin().await.map_err(|_| STORE_ERROR)?;
        locked_checkpoint(
            &mut tx,
            workflow_id,
            run_id,
            template_owner,
            Some(project_id),
            resource_id,
            None,
        )
        .await?
        .ok_or(MISSING)?;
        let result = cancel_v2_workflow_run_in_tx(
            &mut tx,
            workflow_id,
            run_id,
            WorkflowRunResourceScope::Project {
                project_id,
                resource_id,
            },
        )
        .await
        .map_err(|error| match error {
            WorkflowLifecycleError::ActiveOwner { .. } => Failure(
                StatusCode::CONFLICT,
                "Workflow run is currently owned by another executor",
            ),
            _ => STORE_ERROR,
        })?;
        tx.commit().await.map_err(|_| STORE_ERROR)?;
        Ok::<_, Failure>(result)
    }
    .await;
    match result {
        Ok(CancelV2WorkflowRunOutcome::Canceled | CancelV2WorkflowRunOutcome::Preserved) => {
            native_json(
                StatusCode::OK,
                json!({"message": "Workflow run cancelled"}),
                headers,
            )
        }
        Ok(CancelV2WorkflowRunOutcome::Missing) => MISSING.response(headers),
        Err(Failure(StatusCode::INTERNAL_SERVER_ERROR, _)) => {
            Failure(StatusCode::INTERNAL_SERVER_ERROR, CANCEL_RUN_ERROR).response(headers)
        }
        Err(error) => error.response(headers),
    }
}

pub(crate) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let body_bytes = match axum::body::to_bytes(body, 4_718_592).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &parts.headers,
            );
        }
    };
    let is_json = parts
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    let request = Request::from_parts(parts, axum::body::Body::from(body_bytes.clone()));
    if is_json
        && !body_bytes.trim_ascii().is_empty()
        && let Some(message) = super::factory_js_text::json_parse_error(&body_bytes)
    {
        return native_raw_json(
            StatusCode::BAD_REQUEST,
            format!(
                r#"{{"error":"Invalid request body","issues":[{{"field":"body","message":{}}}]}}"#,
                super::factory_js_text::json_string_literal(&message)
            ),
            request.headers(),
        );
    }
    let method = request.method().as_str();
    let path = request.uri().path();
    if path.starts_with("/api/agent-builder/") && path.split('/').nth(3) == Some("") {
        return plain_not_found(request.headers());
    }
    let query = request.uri().query().unwrap_or_default();
    let segments = path.split('/').collect::<Vec<_>>();
    if method == "GET"
        && let [_, "api", "agent-builder", action] = segments.as_slice()
        && let Some(info) = actions::info(&decode_segment(action))
    {
        return native_json(StatusCode::OK, info, request.headers());
    }
    if method == "POST"
        && let [_, "api", "agent-builder", action, route] = segments.as_slice()
        && matches!(
            decode_segment(action).as_str(),
            "workflow-builder" | "merge-template"
        )
        && matches!(
            *route,
            "stream"
                | "stream-legacy"
                | "start"
                | "start-async"
                | "observe"
                | "observe-stream-legacy"
                | "resume"
                | "resume-async"
                | "resume-no-wait"
                | "resume-stream"
        )
    {
        let action = decode_segment(action);
        let route = (*route).to_owned();
        return actions::handle(storage, request, &body_bytes, &action, &route).await;
    }
    if method == "GET" && path == "/api/editor/builder/models/available" {
        if !super::factory_request_gate::local_request(&request) {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
        if let Err(refused) = super::parity::mastra::stored_scope::StoredScope::require(
            request.extensions(),
            request.headers(),
        ) {
            return *refused;
        }
        let Some(listing) = super::factory_scarlett_api_agents::provider_listing() else {
            return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"Error fetching available models"}),
                request.headers(),
            );
        };
        let providers = listing["providers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|provider| provider["connected"] == true)
            .cloned()
            .collect::<Vec<_>>();
        return native_json(
            StatusCode::OK,
            json!({"providers":providers}),
            request.headers(),
        );
    }
    if method == "GET"
        && path == "/api/editor/workflow-builder/settings"
        && planning::Project::configured(request.extensions()).is_some()
    {
        return native_json(StatusCode::OK, json!({"enabled":true}), request.headers());
    }
    if method == "POST" && path == "/api/editor/workflow-builder/stream" {
        if body_bytes.is_empty() {
            return super::factory_scarlett_api_agents::root_not_expected(
                "undefined",
                request.headers(),
            );
        }
        return match super::factory_scarlett_api_agents::validate_agent_execution_body(request)
            .await
        {
            Ok((mut request, _))
                if planning::Project::configured(request.extensions()).is_some() =>
            {
                *request.uri_mut() =
                    axum::http::Uri::from_static("/api/agents/workflow-builder/stream");
                super::factory_scarlett_api_agent_generate::handle(
                    Extension(storage),
                    request.extensions().get().cloned().map(Extension),
                    #[cfg(test)]
                    request.extensions().get().cloned().map(Extension),
                    request,
                )
                .await
            }
            Ok((request, _)) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Workflow builder is not enabled"}),
                request.headers(),
            ),
            Err(response) => response,
        };
    }
    if method == "GET"
        && let [_, "api", "agent-builder", action, "runs"] = segments.as_slice()
    {
        let headers = request.headers();
        let params = match run_list::parse(query, headers) {
            Ok(params) => params,
            Err(response) => return response,
        };
        let action = decode_segment(action);
        if !ACTIONS.contains(&action.as_str()) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":format!("Invalid agent-builder action: {action}")}),
                headers,
            );
        }
        let project = match project_scope::resolve(&storage.pool, request.headers()).await {
            Ok(project) => project,
            Err(response) => return response,
        };
        let project_id = project.project_id.to_string();
        let owner = if action == "merge-template" {
            match super::factory_request_auth::resolve_request_auth(&request) {
                Ok(auth) => Some(auth.user_id),
                Err(_) => {
                    return native_json(
                        StatusCode::UNAUTHORIZED,
                        json!({"error":"unauthorized"}),
                        headers,
                    );
                }
            }
        } else {
            None
        };
        return run_list::list(
            &storage.pool,
            action_workflow(&action),
            params,
            owner.as_deref(),
            &project_id,
            headers,
        )
        .await;
    }
    if method == "GET"
        && let [_, "api", "agent-builder", action, "runs", run_id] = segments.as_slice()
    {
        let headers = request.headers();
        let fields = match run_detail::fields(request.uri().query(), headers) {
            Ok(fields) => fields,
            Err(response) => return response,
        };
        let action = decode_segment(action);
        if !ACTIONS.contains(&action.as_str()) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": format!("Invalid agent-builder action: {action}")}),
                headers,
            );
        }
        let owner = if action == "merge-template" {
            match super::factory_request_auth::resolve_request_auth(&request) {
                Ok(auth) => Some(auth.user_id),
                Err(_) => {
                    return native_json(
                        StatusCode::UNAUTHORIZED,
                        json!({"error": "unauthorized"}),
                        headers,
                    );
                }
            }
        } else {
            None
        };
        let project = match project_scope::resolve(&storage.pool, request.headers()).await {
            Ok(project) => project,
            Err(response) => return response,
        };
        let project_id = project.project_id.to_string();
        let run_id = decode_segment(run_id);
        let requested_resource_id =
            super::factory_scarlett_api_workflows::requested_resource_id(request.uri());
        let resource_id = match super::factory_scarlett_api_workflows::resource_for_run(
            &storage.pool,
            action_workflow(&action),
            &run_id,
            &project_id,
            requested_resource_id.as_deref(),
            headers,
        )
        .await
        {
            Ok(Some(resource_id)) => resource_id,
            Ok(None) => return MISSING.response(headers),
            Err(response) => return response,
        };
        if let Some(owner) = owner.as_deref() {
            return run_detail::read_template(
                &storage.pool,
                action_workflow(&action),
                &run_id,
                owner,
                &project_id,
                resource_id.as_deref(),
                fields,
                "Error getting agent builder action run",
                headers,
            )
            .await;
        }
        return run_detail::read(
            &storage.pool,
            action_workflow(&action),
            &run_id,
            fields,
            "Error getting agent builder action run",
            &project_id,
            resource_id.as_deref(),
            headers,
        )
        .await;
    }
    if method == "POST"
        && let [_, "api", "agent-builder", action, "create-run"] = segments.as_slice()
        && ACTIONS.contains(&decode_segment(action).as_str())
    {
        let action = decode_segment(action);
        let headers = request.headers().clone();
        if form_urlencoded::parse(query.as_bytes())
            .filter(|(key, _)| key == "runId")
            .take(2)
            .count()
            == 2
        {
            return native_json(StatusCode::BAD_REQUEST, duplicate_run_id_issue(), &headers);
        }
        let Ok(axum::extract::Query(params)) =
            axum::extract::Query::<CreateRunQuery>::try_from_uri(request.uri())
        else {
            return native_json(StatusCode::BAD_REQUEST, invalid_query("runId"), &headers);
        };
        let parameters = if is_json && !body_bytes.trim_ascii().is_empty() {
            match serde_json::from_slice::<Value>(&body_bytes) {
                Ok(value) => value,
                Err(_) => {
                    return native_json(
                        StatusCode::BAD_REQUEST,
                        invalid_body("body", "the request body is not valid JSON"),
                        &headers,
                    );
                }
            }
        } else {
            Value::Null
        };
        let run_id = parameters
            .get("runId")
            .map_or(params.run_id.as_deref(), Value::as_str);
        let resource_id = parameters.get("resourceId").and_then(Value::as_str);
        let project = match project_scope::resolve(&storage.pool, request.headers()).await {
            Ok(project) => project,
            Err(response) => return response,
        };
        let project_id = project.project_id.to_string();
        let owner = if action == "merge-template" {
            match super::factory_request_auth::resolve_request_auth(&request) {
                Ok(auth) => Some(auth.user_id),
                Err(_) => {
                    return native_json(
                        StatusCode::UNAUTHORIZED,
                        json!({"error":"unauthorized"}),
                        &headers,
                    );
                }
            }
        } else {
            None
        };
        if action == "merge-template" && run_id.is_some_and(|id| id.is_empty() || id.len() > 200) {
            return native_json(StatusCode::BAD_REQUEST, invalid_query("runId"), &headers);
        }
        return builder_create_run(
            &storage.pool,
            action_workflow(&action),
            run_id,
            resource_id,
            owner.as_deref(),
            &project_id,
            &headers,
        )
        .await;
    }
    if method == "POST"
        && let [_, "api", "agent-builder", action, "runs", run_id, "cancel"] = segments.as_slice()
        && ACTIONS.contains(&decode_segment(action).as_str())
    {
        let action = decode_segment(action);
        let run_id = decode_segment(run_id);
        let headers = request.headers().clone();
        let owner = if action == "merge-template" {
            let Ok(auth) = super::factory_request_auth::resolve_request_auth(&request) else {
                return native_json(
                    StatusCode::UNAUTHORIZED,
                    json!({"error":"unauthorized"}),
                    &headers,
                );
            };
            Some(auth.user_id)
        } else {
            None
        };
        let workflow_id = action_workflow(&action);
        let project = match project_scope::resolve(&storage.pool, request.headers()).await {
            Ok(project) => project,
            Err(response) => return response,
        };
        let project_id = project.project_id.to_string();
        let requested_resource_id =
            super::factory_scarlett_api_workflows::requested_resource_id(request.uri());
        let resource_id = match super::factory_scarlett_api_workflows::resource_for_run(
            &storage.pool,
            workflow_id,
            &run_id,
            &project_id,
            requested_resource_id.as_deref(),
            &headers,
        )
        .await
        {
            Ok(Some(resource_id)) => resource_id,
            Ok(None) => return MISSING.response(&headers),
            Err(response) => return response,
        };
        return builder_cancel_run(
            &storage.pool,
            workflow_id,
            &run_id,
            owner.as_deref(),
            &project_id,
            resource_id.as_deref(),
            &headers,
        )
        .await;
    }
    if path.starts_with("/api/editor/builder/registries")
        || path == "/api/editor/builder/infrastructure"
    {
        return editor_registry(&storage, request, &body_bytes, is_json).await;
    }
    match response_for(method, path, query) {
        Some((status, body)) => native_json(status, body, request.headers()),
        None => not_found(),
    }
}
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "404 Not Found").into_response()
}

#[cfg(test)]
mod embedded_builder_registry_tests {
    use super::{ACTIONS, action_workflow, builder_graph};
    use serde_json::Value;

    fn embedded_actions() -> Value {
        serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/factory-scarlett-api-builder-actions.json"
        )))
        .expect("generated builder actions YAML is valid JSON")
    }

    fn embedded_graphs() -> Value {
        serde_json::from_str(include_str!(concat!(
            env!("OUT_DIR"),
            "/factory-scarlett-builder-graphs.json"
        )))
        .expect("generated builder graphs YAML is valid JSON")
    }

    #[test]
    fn embedded_actions_and_graphs_cover_native_builder_contracts() {
        let actions = embedded_actions();
        assert_eq!(actions.as_object().map(serde_json::Map::len), Some(2));
        assert!(actions.get("code-agent-input-processor").is_some());
        assert!(actions.get("code-agent-output-processor").is_some());

        let graphs = embedded_graphs();
        for action in ACTIONS {
            let workflow = action_workflow(action);
            let original = graphs
                .get(workflow)
                .expect("native workflow has historical graph");
            let native = builder_graph(workflow).expect("native workflow graph exists");
            let original_ids = step_ids(original);
            let native_ids = step_ids(native);
            let mut original_positions = native_ids
                .iter()
                .map(|id| original_ids.iter().position(|candidate| candidate == id))
                .collect::<Option<Vec<_>>>()
                .expect("native steps exist in original graph");
            let ordered_positions = original_positions.clone();
            original_positions.sort_unstable();
            original_positions.dedup();
            assert_eq!(original_positions, ordered_positions, "{workflow}");
            assert!(!native_ids.is_empty(), "{workflow}");
        }
    }

    fn step_ids(value: &Value) -> Vec<String> {
        let mut ids = Vec::new();
        visit(value, &mut ids);
        ids
    }

    fn visit(value: &Value, ids: &mut Vec<String>) {
        match value {
            Value::Array(values) => values.iter().for_each(|value| visit(value, ids)),
            Value::Object(fields) => {
                if fields.get("type").and_then(Value::as_str) == Some("step") {
                    if let Some(id) = fields
                        .get("step")
                        .and_then(|step| step.get("id"))
                        .and_then(Value::as_str)
                    {
                        ids.push(id.to_owned());
                    }
                }
                fields.values().for_each(|value| visit(value, ids));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
#[path = "factory-scarlett-api-builder-run-tests.rs"]
mod run_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-builder-lifecycle-tests.rs"]
mod lifecycle_tests;
