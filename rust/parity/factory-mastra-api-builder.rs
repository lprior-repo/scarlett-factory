//! Native no-model validation and configuration routes for Mastra builders.
//! Factory's auth middleware gates `/api` before route dispatch (`factory.js:1654-1660`; `auth.js:657-684`).
use axum::{
    extract::{Extension, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};

use super::{
    Original, ProjectReads, factory_health, factory_mastra_api_workflows, native_json,
    native_raw_json,
};

const ACTIONS: [&str; 2] = ["merge-template", "workflow-builder"];
#[derive(serde::Deserialize)]
struct BuilderRunQuery {
    fields: Option<String>,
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

/// V8 `JSON.parse` wording for the malformed bodies the shipped app reports.
pub(super) fn json_parse_message(body: &[u8], error: &serde_json::Error) -> String {
    if body == b"{" {
        return "Expected property name or '}' in JSON at position 1 (line 1 column 2)".to_owned();
    }
    if error.classify() == serde_json::error::Category::Eof {
        return "Unexpected end of JSON input".to_owned();
    }
    if error.to_string().starts_with("trailing comma") {
        let line = error.line();
        let lines_before: usize = body
            .split(|byte| *byte == b'\n')
            .take(line - 1)
            .map(|text| text.len() + 1)
            .sum();
        let position = lines_before + error.column() - 1;
        return format!(
            "Expected double-quoted property name in JSON at position {position} (line {line} column {})",
            error.column()
        );
    }
    if error.to_string().starts_with("key must be a string") {
        let line = error.line();
        let lines_before: usize = body
            .split(|byte| *byte == b'\n')
            .take(line - 1)
            .map(|text| text.len() + 1)
            .sum();
        let position = lines_before + error.column() - 1;
        return format!(
            "Expected property name or '}}' in JSON at position {position} (line {line} column {})",
            error.column()
        );
    }
    "Invalid JSON".to_owned()
}

fn decode_segment(segment: &str) -> String {
    let query = format!("v={segment}");
    form_urlencoded::parse(query.as_bytes())
        .next()
        .map_or_else(|| segment.to_owned(), |(_, value)| value.into_owned())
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
        // `merge-template` is the registration key but its workflow storage ID is
        // `agent-builder-template` (agent-builder-BzgkZkc7.js:32-41; dist-dUeGFGe5.js:57220-57223, 61158-61162).
        let workflow_id = match action.as_str() {
            "merge-template" => "agent-builder-template",
            _ => action.as_str(),
        };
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
    let headers: HeaderMap = request.headers().clone();
    match response_for(method, path, query) {
        Some((status, body)) => native_json(status, body, &headers),
        // These are the server's complete builder route registrations; unmatched paths/methods miss (agent-builder-BzgkZkc7.js:45-74; editor-builder-BadnzqFM.js:78-223; workflow-builder-C13VjvPi.js:17-42; builder-registry-DvnU_YM0.js:168-291).
        None => not_found(),
    }
}
fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "404 Not Found").into_response()
}
