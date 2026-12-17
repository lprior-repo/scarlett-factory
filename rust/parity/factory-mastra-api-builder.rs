use axum::{
    extract::{Extension, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, factory_health, factory_mastra_api_workflows, native_json,
    native_raw_json,
};

const ACTIONS: [&str; 2] = ["merge-template", "workflow-builder"];
const CREATE_RUN_ERROR: &str = "Error creating workflow run";
const CANCEL_RUN_ERROR: &str = "Error canceling workflow run";
const BUILDER_GRAPHS: &str = include_str!("factory-mastra-builder-graphs.json");
#[derive(serde::Deserialize)]
struct BuilderRunQuery {
    fields: Option<String>,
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

fn duplicate_fields_issue() -> Value {
    json!({
        "error": "Invalid query parameters",
        "issues": [{
            "field": "fields",
            "message": "Invalid input: expected string, received array"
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
    let timestamp = Utc::now();
    let snapshot = json!({
        "runId": run_id,
        "status": "pending",
        "value": {},
        "context": {},
        "activePaths": [],
        "serializedStepGraph": graph,
        "activeStepsPath": {},
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {},
        "timestamp": timestamp.timestamp_millis()
    });
    match sqlx::query(
        r#"INSERT INTO mastra_workflow_snapshot (workflow_name, run_id, "resourceId", snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, $4, $5, $5, $6, $6)
           ON CONFLICT (workflow_name, run_id) DO NOTHING"#,
    )
    .bind(workflow_id)
    .bind(&run_id)
    .bind(resource_id)
    .bind(snapshot)
    .bind(timestamp.naive_utc())
    .bind(timestamp)
    .execute(pool)
    .await
    {
        Ok(_) => native_json(StatusCode::OK, json!({"runId": run_id}), headers),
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
        Ok(true) => native_json(
            StatusCode::OK,
            json!({"message": "Workflow run cancelled"}),
            headers,
        ),
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Workflow run not found"}),
            headers,
        ),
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
    if method == "GET"
        && let [_, "api", "agent-builder", action, "runs", run_id] = segments.as_slice()
        && ACTIONS.contains(&decode_segment(action).as_str())
    {
        let action = decode_segment(action);
        let run_id = decode_segment(run_id);
        let headers = request.headers().clone();
        let fields = match axum::extract::Query::<BuilderRunQuery>::try_from_uri(request.uri()) {
            Ok(axum::extract::Query(params)) => params.fields,
            Err(_) => {
                let issue = if form_urlencoded::parse(query.as_bytes())
                    .filter(|(key, _)| key == "fields")
                    .count()
                    > 1
                {
                    duplicate_fields_issue()
                } else {
                    invalid_query("fields")
                };
                return native_json(StatusCode::BAD_REQUEST, issue, &headers);
            }
        };
        let workflow_id = action_workflow(&action);
        return match factory_mastra_api_workflows::run_result(
            &storage.pool,
            workflow_id,
            &run_id,
            fields.as_deref(),
        )
        .await
        {
            Ok(Some(result)) => native_json(StatusCode::OK, result, &headers),
            Ok(None) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Workflow run not found"}),
                &headers,
            ),
            Err(_) => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Error getting agent builder action run"}),
                &headers,
            ),
        };
    }
    if method == "GET"
        && let [_, "api", "agent-builder", action, "runs"] = segments.as_slice()
    {
        let action = decode_segment(action);
        let headers = request.headers().clone();
        let params = match factory_mastra_api_workflows::parse_runs_query(query) {
            Ok(params) => params,
            Err(issues) => {
                return factory_mastra_api_workflows::invalid_query_multi(&issues, &headers);
            }
        };
        if !ACTIONS.contains(&action.as_str())
            && let Some(error) = action_error(path)
        {
            return native_json(StatusCode::BAD_REQUEST, error, &headers);
        }
        return factory_mastra_api_workflows::list_runs(
            &storage.pool,
            action_workflow(&action),
            &params,
            &headers,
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
