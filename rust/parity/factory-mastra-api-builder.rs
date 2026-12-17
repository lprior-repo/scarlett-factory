use axum::{
    extract::{Extension, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use mastra_pg::{
    workflow_lifecycle::{CancelV2WorkflowRunOutcome, WorkflowRunResourceScope, cancel_v2_workflow_run},
    workflow_run_checkpoints::{
        WorkflowRunCheckpointRequest, lock_workflow_run_checkpoint,
        write_workflow_run_checkpoint_in_tx,
    },
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, factory_health, factory_mastra_api_workflows::run_detail, native_json,
    native_raw_json,
};

#[path = "factory-mastra-api-builder-run-list.rs"]
pub(super) mod run_list;

const ACTIONS: [&str; 2] = ["merge-template", "workflow-builder"];
const CREATE_RUN_ERROR: &str = "Error creating workflow run";
const CANCEL_RUN_ERROR: &str = "Error canceling workflow run";
const BUILDER_GRAPHS: &str = include_str!("factory-mastra-builder-graphs.json");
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

fn invalid_body(fields: &[&str]) -> Value {
    let issues = fields
        .iter()
        .map(|field| json!({"field": field, "message": "Invalid input: expected string, received undefined"}))
        .collect::<Vec<_>>();
    json!({"error": "Invalid request body", "issues": issues})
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
                    | "observe"
                    | "observe-stream-legacy"
                    | "resume-async"
                    | "resume-no-wait"
                    | "resume"
                    | "resume-stream"
            )
        );
        if has_required_run_id && !query_has_run_id {
            return Some((StatusCode::BAD_REQUEST, invalid_query("runId")));
        }
        return action_error(path).map(|error| (StatusCode::BAD_REQUEST, error));
    }
    match (method, path) {
        ("GET", "/api/agent-builder") => {
            serde_json::from_str(include_str!("factory-mastra-api-builder-actions.json"))
                .ok()
                .map(|body| (StatusCode::OK, body))
        }
        ("GET", "/api/editor/builder/settings") => Some((
            StatusCode::OK,
            json!({"enabled": false, "modelPolicy": {"active": false}}),
        )),
        ("GET", "/api/editor/builder/models/available") => {
            Some((StatusCode::OK, json!({"providers": []})))
        }
        ("GET", "/api/editor/workflow-builder/settings") => {
            Some((StatusCode::OK, json!({"enabled": false})))
        }
        ("GET", "/api/editor/builder/infrastructure") => serde_json::from_str(include_str!(
            "factory-mastra-api-builder-infrastructure.json"
        ))
        .ok()
        .map(|body| (StatusCode::OK, body)),
        ("GET", "/api/editor/builder/registries") => Some((
            StatusCode::OK,
            json!({"registries": [{"id": "skills-sh", "enabled": false, "label": "skills.sh"}]}),
        )),
        ("GET", path)
            if path.starts_with("/api/editor/builder/registries/") && path.ends_with("/search") =>
        {
            Some((StatusCode::BAD_REQUEST, invalid_query("q")))
        }
        ("GET", path)
            if path.starts_with("/api/editor/builder/registries/")
                && path.ends_with("/popular") =>
        {
            Some((
                StatusCode::NOT_FOUND,
                json!({"error": "Registry not found"}),
            ))
        }
        ("GET", path)
            if path.starts_with("/api/editor/builder/registries/")
                && path.ends_with("/preview") =>
        {
            Some((
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid query parameters", "issues": [
                    {"field": "owner", "message": "Invalid input: expected string, received undefined"},
                    {"field": "repo", "message": "Invalid input: expected string, received undefined"},
                    {"field": "path", "message": "Invalid input: expected string, received undefined"}
                ]}),
            ))
        }
        ("POST", path)
            if path.starts_with("/api/editor/builder/registries/")
                && path.ends_with("/install") =>
        {
            Some((
                StatusCode::BAD_REQUEST,
                invalid_body(&["owner", "repo", "skillName"]),
            ))
        }
        ("POST", "/api/editor/workflow-builder/stream") => Some((
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "messages", "message": "Invalid input"}]}),
        )),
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
    headers: &HeaderMap,
) -> Response {
    let run_id = requested_run_id
        .filter(|value| !value.is_empty())
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    let graph = serde_json::from_str::<Value>(BUILDER_GRAPHS)
        .ok()
        .and_then(|mut graphs| graphs.as_object_mut()?.remove(workflow_id));
    let Some(graph) = graph else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":CREATE_RUN_ERROR}),
            headers,
        );
    };
    let timestamp = chrono::Utc::now().timestamp_millis();
    let header = json!({
        "runId": run_id,
        "status": "pending",
        "activePaths": [],
        "serializedStepGraph": graph,
        "activeStepsPath": {},
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {},
        "timestamp": timestamp
    });
    let steps = Map::new();
    let request = WorkflowRunCheckpointRequest {
        workflow_name: workflow_id,
        run_id: &run_id,
        resource_id,
        thread_id: None,
        header: &header,
        steps: &steps,
        state: None,
        state_base: None,
        state_patch: None,
        expected_status: None,
        fence: None,
    };
    let result = async {
        let mut tx = pool.begin().await.map_err(|_| ())?;
        lock_workflow_run_checkpoint(&mut tx, workflow_id, &run_id, None)
            .await
            .map_err(|_| ())?;
        let exists = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2)",
        )
        .bind(workflow_id)
        .bind(&run_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| ())?;
        if !exists {
            let checkpoint = write_workflow_run_checkpoint_in_tx(&mut tx, request)
                .await
                .map_err(|_| ())?;
            if checkpoint.is_none() {
                return Err(());
            }
        }
        tx.commit().await.map_err(|_| ())?;
        Ok::<(), ()>(())
    }
    .await;
    match result {
        Ok(()) => native_json(StatusCode::OK, json!({"runId": run_id}), headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": CREATE_RUN_ERROR}),
            headers,
        ),
    }
}

async fn builder_cancel_run(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Response {
    match cancel_v2_workflow_run(
        pool,
        workflow_id,
        run_id,
        WorkflowRunResourceScope::Unscoped,
    )
    .await
    {
        Ok(CancelV2WorkflowRunOutcome::Canceled | CancelV2WorkflowRunOutcome::Preserved) => {
            native_json(
                StatusCode::OK,
                json!({"message": "Workflow run cancelled"}),
                headers,
            )
        }
        Ok(CancelV2WorkflowRunOutcome::Missing) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Workflow run not found"}),
            headers,
        ),
        Err(mastra_pg::workflow_lifecycle::WorkflowLifecycleError::ActiveOwner { .. }) => {
            native_json(
                StatusCode::CONFLICT,
                json!({"error": "Workflow run is currently owned by another executor"}),
                headers,
            )
        }
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": CANCEL_RUN_ERROR}),
            headers,
        ),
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
    if method == "POST"
        && body_bytes.is_empty()
        && matches!(
            segments.as_slice(),
            ["", "api", "editor", "builder", "registries", _, "install"]
                | ["", "api", "editor", "workflow-builder", "stream"]
        )
    {
        return super::factory_mastra_api_agents::root_not_expected("undefined", request.headers());
    }
    if method == "GET" && let [_, "api", "agent-builder", action, "runs"] = segments.as_slice() {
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
        return run_list::list(&storage.pool, action_workflow(&action), params, headers).await;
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
        return run_detail::read(
            &storage.pool,
            action_workflow(&action),
            &decode_segment(run_id),
            fields,
            "Error getting agent builder action run",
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
                    return native_json(StatusCode::BAD_REQUEST, invalid_body(&["body"]), &headers);
                }
            }
        } else {
            Value::Null
        };
        let run_id = parameters
            .get("runId")
            .map_or(params.run_id.as_deref(), Value::as_str);
        let resource_id = parameters.get("resourceId").and_then(Value::as_str);
        return builder_create_run(
            &storage.pool,
            action_workflow(&action),
            run_id,
            resource_id,
            &headers,
        )
        .await;
    }
    if method == "POST"
        && let [_, "api", "agent-builder", action, "runs", run_id, "cancel"] = segments.as_slice()
        && ACTIONS.contains(&decode_segment(action).as_str())
    {
        let action = decode_segment(action);
        let workflow_id = action_workflow(&action);
        let run_id = decode_segment(run_id);
        let headers = request.headers().clone();
        return builder_cancel_run(&storage.pool, workflow_id, &run_id, &headers).await;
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
#[path = "factory-mastra-api-builder-run-tests.rs"]
mod run_tests;

#[cfg(test)]
#[path = "factory-mastra-api-builder-lifecycle-tests.rs"]
mod lifecycle_tests;
