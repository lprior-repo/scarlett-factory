//! Native parity for Scarlett's unconfigured Mastra workspace registry.
//!
//! Scarlett registers no Mastra or agent workspaces. Filesystem and skill
//! operations therefore resolve to the shipped missing-workspace responses;
//! skills.sh discovery routes that require an external service remain proxied.
//! Factory's auth gate runs before all `/api` routes (`@mastra/factory/dist/factory.js:1654-1660`;
//! `auth.js:657-684`); Hono method/path misses are default 404s (`hono/dist/hono-base.js:13-15,261-270`).

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};

use super::{Original, native_json, original};

const BODY_LIMIT: usize = 4_718_592;

fn query(request: &Request, name: &str) -> Option<String> {
    let pairs = super::query_pairs(request)?;
    pairs
        .into_iter()
        .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
}

fn error(status: StatusCode, message: impl Into<String>, request: &Request) -> Response {
    native_json(status, json!({"error": message.into()}), request.headers())
}
fn invalid_query(issues: Vec<Value>, request: &Request) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid query parameters", "issues": issues}),
        request.headers(),
    )
}

fn missing_query_issue(name: &str) -> Value {
    json!({"field": name, "message": "Invalid input: expected string, received undefined"})
}

fn number_query_issue(name: &str, value: &str) -> Value {
    let received = match query_number_value(value) {
        Some(number) if number.is_infinite() && number.is_sign_negative() => "-Infinity",
        Some(number) if number.is_infinite() => "Infinity",
        _ => "NaN",
    };
    json!({"field": name, "message": format!("Invalid input: expected number, received {received}")})
}

fn query_number_value(value: &str) -> Option<f64> {
    let value = value.trim();
    if value.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0b", 2),
        ("0B", 2),
        ("0o", 8),
        ("0O", 8),
    ] {
        if let Some(digits) = value.strip_prefix(prefix) {
            if digits.is_empty() {
                return None;
            }
            let mut number = 0.0_f64;
            for digit in digits.chars() {
                number = number * f64::from(radix) + f64::from(digit.to_digit(radix)?);
                if !number.is_finite() {
                    return Some(number);
                }
            }
            return Some(number);
        }
    }
    value.parse::<f64>().ok()
}

fn valid_query_number(value: &str) -> bool {
    query_number_value(value).is_some_and(f64::is_finite)
}
fn invalid_body(parts: &axum::http::request::Parts, issues: Vec<Value>) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": issues}),
        &parts.headers,
    )
}

fn string_field_issue(value: &Value, field: &str) -> Option<Value> {
    let received = match value.get(field) {
        Some(Value::String(_)) => return None,
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        None => "undefined",
    };
    Some(json!({
        "field": field,
        "message": format!("Invalid input: expected string, received {received}")
    }))
}

fn ok(body: Value, request: &Request) -> Response {
    native_json(StatusCode::OK, body, request.headers())
}

async fn body_json(
    request: Request,
) -> Result<(axum::http::request::Parts, Value), (axum::http::request::Parts, StatusCode)> {
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return Err((parts, StatusCode::PAYLOAD_TOO_LARGE)),
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Ok((parts, value)),
        Err(_) => Err((parts, StatusCode::BAD_REQUEST)),
    }
}

fn body_error(parts: &axum::http::request::Parts, status: StatusCode, message: &str) -> Response {
    native_json(status, json!({"error": message}), &parts.headers)
}

pub(super) async fn handle(State(original_state): State<Original>, request: Request) -> Response {
    let Some(tail) = request.uri().path().strip_prefix("/api/workspaces") else {
        return error(StatusCode::NOT_FOUND, "Not found", &request);
    };
    if tail.is_empty() || tail == "/" {
        return ok(json!({"workspaces": []}), &request);
    }
    let Some((workspace_id, rest)) = tail.strip_prefix('/').and_then(|tail| tail.split_once('/'))
    else {
        return ok(json!({"isWorkspaceConfigured": false}), &request);
    };
    if workspace_id.is_empty() || workspace_id == "." || workspace_id == ".." {
        return error(StatusCode::NOT_FOUND, "Workspace not found", &request);
    }
    let rest = rest.to_owned();
    route(original_state, request, &rest).await
}

async fn route(original_state: Original, request: Request, rest: &str) -> Response {
    match (request.method().as_str(), rest) {
        ("GET", "fs/read") => filesystem_read(request),
        ("GET", "fs/list") => filesystem_list(request),
        ("GET", "fs/stat") | ("DELETE", "fs/delete") => filesystem_missing(request),
        ("POST", "fs/write") => filesystem_write(request).await,
        ("POST", "fs/mkdir") => filesystem_mkdir(request).await,
        ("GET", "search") => workspace_search(request),
        ("POST", "index") => workspace_index(request).await,
        ("GET", "skills") => ok(json!({"skills": [], "isSkillsConfigured": false}), &request),
        ("GET", "skills/search") => skills_search(request),
        ("POST", "skills-sh/install" | "skills-sh/remove" | "skills-sh/update") => {
            skills_sh_mutation(request, rest).await
        }
        ("GET", path) if path.starts_with("skills/") => error(
            StatusCode::NOT_FOUND,
            "No workspace with skills configured",
            &request,
        ),
        ("GET", "skills-sh/search") => skills_sh_search(original_state, request).await,
        ("GET", "skills-sh/popular") => skills_sh_popular(original_state, request).await,
        ("GET", "skills-sh/preview") => skills_sh_preview(original_state, request).await,
        _ => error(StatusCode::NOT_FOUND, "Not found", &request),
    }
}

fn required_path(request: &Request) -> Result<String, Response> {
    let Some(path) = query(request, "path") else {
        return Err(invalid_query(vec![missing_query_issue("path")], request));
    };
    if path.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "Path is required", request));
    }
    Ok(path)
}

fn filesystem_read(request: Request) -> Response {
    match required_path(&request) {
        Ok(_) => error(
            StatusCode::NOT_FOUND,
            "No workspace filesystem configured",
            &request,
        ),
        Err(response) => response,
    }
}

fn filesystem_list(request: Request) -> Response {
    match required_path(&request) {
        Ok(path) => ok(
            json!({"path": path, "entries": [], "error": "No workspace filesystem configured"}),
            &request,
        ),
        Err(response) => response,
    }
}

fn filesystem_missing(request: Request) -> Response {
    match required_path(&request) {
        Ok(_) => error(
            StatusCode::NOT_FOUND,
            "No workspace filesystem configured",
            &request,
        ),
        Err(response) => response,
    }
}

fn string_fields_issues(value: &Value, fields: &[&str]) -> Vec<Value> {
    fields
        .iter()
        .filter_map(|field| string_field_issue(value, field))
        .collect()
}

async fn filesystem_write(request: Request) -> Response {
    let (parts, value) = match body_json(request).await {
        Ok(parsed) => parsed,
        Err((parts, status)) => return body_error(&parts, status, "Invalid request body"),
    };
    let issues = string_fields_issues(&value, &["path", "content"]);
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if value.get("path").and_then(Value::as_str) == Some("") {
        return body_error(
            &parts,
            StatusCode::BAD_REQUEST,
            "Path and content are required",
        );
    }
    body_error(
        &parts,
        StatusCode::NOT_FOUND,
        "No workspace filesystem configured",
    )
}

async fn filesystem_mkdir(request: Request) -> Response {
    let (parts, value) = match body_json(request).await {
        Ok(parsed) => parsed,
        Err((parts, status)) => return body_error(&parts, status, "Invalid request body"),
    };
    let issues = string_fields_issues(&value, &["path"]);
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if value.get("path").and_then(Value::as_str) == Some("") {
        return body_error(&parts, StatusCode::BAD_REQUEST, "Path is required");
    }
    body_error(
        &parts,
        StatusCode::NOT_FOUND,
        "No workspace filesystem configured",
    )
}

fn required_search_query(request: &Request) -> Result<String, Response> {
    let Some(query_value) = query(request, "query") else {
        return Err(invalid_query(vec![missing_query_issue("query")], request));
    };
    if query_value.is_empty() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "Search query is required",
            request,
        ));
    }
    Ok(query_value)
}

fn workspace_search(request: Request) -> Response {
    let search = match required_search_query(&request) {
        Ok(search) => search,
        Err(response) => return response,
    };
    let mode = query(&request, "mode").unwrap_or_else(|| "bm25".to_owned());
    if !matches!(mode.as_str(), "bm25" | "vector" | "hybrid") {
        return invalid_query(
            vec![json!({
                "field": "mode",
                "message": "Invalid option: expected one of \"bm25\"|\"vector\"|\"hybrid\""
            })],
            &request,
        );
    }
    ok(
        json!({"results": [], "query": search, "mode": mode}),
        &request,
    )
}

async fn workspace_index(request: Request) -> Response {
    let (parts, value) = match body_json(request).await {
        Ok(parsed) => parsed,
        Err((parts, status)) => return body_error(&parts, status, "Invalid request body"),
    };
    let issues = string_fields_issues(&value, &["path", "content"]);
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if value.get("path").and_then(Value::as_str) == Some("") {
        return body_error(
            &parts,
            StatusCode::BAD_REQUEST,
            "Path and content are required",
        );
    }
    body_error(&parts, StatusCode::NOT_FOUND, "No workspace configured")
}

fn skills_search(request: Request) -> Response {
    let search = match required_search_query(&request) {
        Ok(search) => search,
        Err(response) => return response,
    };
    ok(json!({"results": [], "query": search}), &request)
}

async fn skills_sh_mutation(request: Request, rest: &str) -> Response {
    let (parts, value) = match body_json(request).await {
        Ok(parsed) => parsed,
        Err((parts, status)) => return body_error(&parts, status, "Invalid request body"),
    };
    let required = match rest {
        "skills-sh/install" => &["owner", "repo", "skillName"][..],
        "skills-sh/remove" => &["skillName"][..],
        _ => &[][..],
    };
    let mut issues = string_fields_issues(&value, required);
    if rest == "skills-sh/update"
        && value.get("skillName").is_some()
        && let Some(issue) = string_field_issue(&value, "skillName")
    {
        issues.push(issue);
    }
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    body_error(&parts, StatusCode::NOT_FOUND, "Workspace not found")
}

async fn skills_sh_search(original_state: Original, request: Request) -> Response {
    let Some(_) = query(&request, "q") else {
        return invalid_query(vec![missing_query_issue("q")], &request);
    };
    if let Some(limit) = query(&request, "limit")
        && !valid_query_number(&limit)
    {
        return invalid_query(vec![number_query_issue("limit", &limit)], &request);
    }
    proxy_skills_sh_upstream(original_state, request).await
}

async fn skills_sh_popular(original_state: Original, request: Request) -> Response {
    let mut issues = Vec::new();
    for name in ["limit", "offset"] {
        if let Some(value) = query(&request, name)
            && !valid_query_number(&value)
        {
            issues.push(number_query_issue(name, &value));
        }
    }
    if !issues.is_empty() {
        return invalid_query(issues, &request);
    }
    proxy_skills_sh_upstream(original_state, request).await
}

async fn skills_sh_preview(original_state: Original, request: Request) -> Response {
    let issues = ["owner", "repo", "path"]
        .into_iter()
        .filter(|name| query(&request, name).is_none())
        .map(missing_query_issue)
        .collect::<Vec<_>>();
    if !issues.is_empty() {
        return invalid_query(issues, &request);
    }
    proxy_skills_sh_upstream(original_state, request).await
}

// Only the validated fetches themselves remain proxied:
// workspace-CgIZRc2P.js:844-868,880-905,952-968.
async fn proxy_skills_sh_upstream(original_state: Original, request: Request) -> Response {
    original::proxy(State(original_state), request).await
}
