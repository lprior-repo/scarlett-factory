//! Native parity for Scarlett's unconfigured Mastra workspace registry.
//!
//! Scarlett registers no Mastra or agent workspaces. Filesystem and skill
//! operations therefore resolve to the shipped missing-workspace responses;
//! skills.sh discovery routes fetch the external skills.sh API natively.
//! Factory's auth gate runs before all `/api` routes (`@mastra/factory/dist/factory.js:1654-1660`;
//! `auth.js:657-684`); Hono method/path misses are default 404s (`hono/dist/hono-base.js:13-15,261-270`).

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;
use std::time::Duration;

use super::factory_js_text;
use super::{native_json, native_raw_json};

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
    let number = factory_js_text::js_number(Some(value));
    let received = if number.is_nan() {
        "NaN"
    } else if number.is_sign_negative() {
        "-Infinity"
    } else {
        "Infinity"
    };
    json!({"field": name, "message": format!("Invalid input: expected number, received {received}")})
}

fn valid_query_number(value: &str) -> bool {
    factory_js_text::js_number(Some(value)).is_finite()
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

pub(super) async fn handle(request: Request) -> Response {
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
    route(request, &rest).await
}

async fn route(request: Request, rest: &str) -> Response {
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
        ("GET", "skills-sh/search") => skills_sh_search(request).await,
        ("GET", "skills-sh/popular") => skills_sh_popular(request).await,
        ("GET", "skills-sh/preview") => skills_sh_preview(request).await,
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

async fn skills_sh_search(request: Request) -> Response {
    let Some(search) = query(&request, "q") else {
        return invalid_query(vec![missing_query_issue("q")], &request);
    };
    if let Some(limit) = query(&request, "limit")
        && !valid_query_number(&limit)
    {
        return invalid_query(vec![number_query_issue("limit", &limit)], &request);
    }
    let url = format!(
        "{SKILLS_SH_API_URL}/api/skills?query={}&pageSize={}",
        encode_uri_component(&search),
        js_number_string(number_param(&request, "limit", 10.0))
    );
    skills_sh_get(&url, request, |data| {
        Ok(search_body(&search, skill_list(data)?, data).to_string())
    })
    .await
}

async fn skills_sh_popular(request: Request) -> Response {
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
    let limit = number_param(&request, "limit", 10.0);
    let offset = number_param(&request, "offset", 0.0);
    let page = if offset > 0.0 {
        (offset / limit).floor() + 1.0
    } else {
        1.0
    };
    let url = format!(
        "{SKILLS_SH_API_URL}/api/skills/top?pageSize={}&page={}",
        js_number_string(limit),
        js_number_string(page)
    );
    skills_sh_get(&url, request, |data| {
        Ok(popular_body(skill_list(data)?, data, limit, offset))
    })
    .await
}

async fn skills_sh_preview(request: Request) -> Response {
    let (Some(owner), Some(repo), Some(skill_name)) = (
        query(&request, "owner"),
        query(&request, "repo"),
        query(&request, "path"),
    ) else {
        let issues = ["owner", "repo", "path"]
            .into_iter()
            .filter(|name| query(&request, name).is_none())
            .map(missing_query_issue)
            .collect::<Vec<_>>();
        return invalid_query(issues, &request);
    };
    let url = format!(
        "{SKILLS_SH_API_URL}/api/skills/{}/{}/{}/content",
        encode_uri_component(&owner),
        encode_uri_component(&repo),
        encode_uri_component(&skill_name)
    );
    let data = match fetch_skills_sh(&url).await {
        Ok(data) => data,
        // The workspace preview route reports every non-2xx upstream status as not found.
        Err(UpstreamError::Status(_)) => {
            return error(
                StatusCode::NOT_FOUND,
                format!("Could not find skill \"{skill_name}\" for {owner}/{repo}"),
                &request,
            );
        }
        Err(failure) => return upstream_error(failure, &request),
    };
    let content = match first_truthy(&data, &["instructions", "raw"]) {
        Ok(Some(content)) => content,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                format!("No content available for skill \"{skill_name}\""),
                &request,
            );
        }
        Err(message) => return error(StatusCode::INTERNAL_SERVER_ERROR, message, &request),
    };
    ok(json!({"content": content}), &request)
}

const SKILLS_SH_API_URL: &str = "https://skills-api-production.up.railway.app";
const SKILLS_SH_TIMEOUT: Duration = Duration::from_secs(10);
static SKILLS_SH_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

enum UpstreamError {
    /// The upstream answered with a non-2xx status.
    Status(StatusCode),
    /// The request or body read failed; the message is what Node's `fetch` rejects with.
    Failed(String),
}

/// Node's `fetch` followed by `response.json()`. The timeout covers the request until headers
/// arrive: the shipped route clears its timer once `fetch` resolves, so the body read is unbounded.
async fn fetch_skills_sh(url: &str) -> Result<Value, UpstreamError> {
    let sent = tokio::time::timeout(SKILLS_SH_TIMEOUT, SKILLS_SH_CLIENT.get(url).send())
        .await
        .map_err(|_| UpstreamError::Failed("This operation was aborted".to_owned()))?;
    let response = sent.map_err(|_| UpstreamError::Failed("fetch failed".to_owned()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(UpstreamError::Status(status));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| UpstreamError::Failed("terminated".to_owned()))?;
    if let Some(message) = factory_js_text::json_parse_error(&bytes) {
        return Err(UpstreamError::Failed(message));
    }
    serde_json::from_slice(&bytes).map_err(|error| UpstreamError::Failed(error.to_string()))
}

fn upstream_error(failure: UpstreamError, request: &Request) -> Response {
    match failure {
        UpstreamError::Status(status) => error(
            StatusCode::BAD_GATEWAY,
            format!(
                "Skills API error: {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            ),
            request,
        ),
        UpstreamError::Failed(message) => {
            error(StatusCode::INTERNAL_SERVER_ERROR, message, request)
        }
    }
}

/// Fetches `url` and answers with `body(&data)`. A failure in `body` is the TypeError the
/// shipped route reports as a 500.
async fn skills_sh_get(
    url: &str,
    request: Request,
    body: impl FnOnce(&Value) -> Result<String, String>,
) -> Response {
    let data = match fetch_skills_sh(url).await {
        Ok(data) => data,
        Err(failure) => return upstream_error(failure, &request),
    };
    match body(&data) {
        Ok(text) => native_raw_json(StatusCode::OK, text, request.headers()),
        Err(message) => error(StatusCode::INTERNAL_SERVER_ERROR, message, &request),
    }
}

fn number_param(request: &Request, name: &str, default: f64) -> f64 {
    query(request, name).map_or(default, |value| {
        factory_js_text::js_number(Some(value.as_str()))
    })
}

/// JavaScript's `String(number)`: the shortest round-trip digits, laid out as `Number::toString` does.
fn js_number_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return String::from(if value > 0.0 { "Infinity" } else { "-Infinity" });
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    // `{:e}` prints the shortest round-trip digits as `d[.ddd]e<exponent>`.
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("`{:e}` always prints an exponent");
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i64;
    let n = exponent
        .parse::<i64>()
        .expect("`{:e}` exponent is an integer")
        + 1;
    let body = if (k..=21).contains(&n) {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if (1..=21).contains(&n) {
        let (int, frac) = digits.split_at(n as usize);
        format!("{int}.{frac}")
    } else if (-5..=0).contains(&n) {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exp = n - 1;
        let exp_sign = if exp < 0 { '-' } else { '+' };
        let (head, tail) = digits.split_at(1);
        if tail.is_empty() {
            format!("{head}e{exp_sign}{}", exp.abs())
        } else {
            format!("{head}.{tail}e{exp_sign}{}", exp.abs())
        }
    };
    format!("{sign}{body}")
}

/// `encodeURIComponent`: escapes every byte outside its unreserved set.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Copies each `(key, field)` that `source` has; JavaScript omits `undefined` properties
/// when the response is serialised.
fn copy_present(into: &mut Map<String, Value>, source: &Value, pairs: &[(&str, &str)]) {
    for (key, field) in pairs {
        if let Some(value) = source.get(*field) {
            into.insert((*key).to_owned(), value.clone());
        }
    }
}

fn skill_entry(entry: &Value) -> Result<Value, String> {
    if entry.is_null() {
        return Err("Cannot read properties of null (reading 'skillId')".to_owned());
    }
    let mut skill = Map::new();
    copy_present(
        &mut skill,
        entry,
        &[
            ("id", "skillId"),
            ("name", "name"),
            ("installs", "installs"),
            ("topSource", "source"),
        ],
    );
    Ok(Value::Object(skill))
}

/// `data.skills.map(...)`; the errors are the TypeError messages V8 reports for each shape.
fn skill_list(data: &Value) -> Result<Vec<Value>, String> {
    let skills = match data {
        Value::Null => return Err("Cannot read properties of null (reading 'skills')".to_owned()),
        Value::Object(fields) => fields.get("skills"),
        _ => None,
    };
    match skills {
        Some(Value::Array(entries)) => entries.iter().map(skill_entry).collect(),
        Some(Value::Null) => Err("Cannot read properties of null (reading 'map')".to_owned()),
        None => Err("Cannot read properties of undefined (reading 'map')".to_owned()),
        Some(_) => Err("data.skills.map is not a function".to_owned()),
    }
}

fn search_body(search: &str, skills: Vec<Value>, data: &Value) -> Value {
    let mut body = Map::new();
    body.insert("query".to_owned(), json!(search));
    body.insert("searchType".to_owned(), json!("query"));
    body.insert("skills".to_owned(), Value::Array(skills));
    copy_present(&mut body, data, &[("count", "total")]);
    Value::Object(body)
}

fn popular_body(skills: Vec<Value>, data: &Value, limit: f64, offset: f64) -> String {
    let mut body = Map::new();
    body.insert("skills".to_owned(), Value::Array(skills));
    copy_present(&mut body, data, &[("count", "total")]);
    // `limit` and `offset` are written as JavaScript number text: serde_json prints integers past
    // 2^53 in exponent form, which `JSON.stringify` does not. `skills` is always present, so the
    // object always ends with a closing brace to replace.
    let mut text = Value::Object(body).to_string();
    text.pop();
    text.push_str(&format!(
        r#","limit":{},"offset":{}}}"#,
        js_number_string(limit),
        js_number_string(offset)
    ));
    text
}

/// `data.instructions || data.raw`: the first truthy candidate, `None` when none is truthy.
fn first_truthy(data: &Value, keys: &[&str]) -> Result<Option<Value>, String> {
    if data.is_null() {
        return Err("Cannot read properties of null (reading 'instructions')".to_owned());
    }
    Ok(keys
        .iter()
        .filter_map(|key| data.get(*key))
        .find(|value| is_truthy(value))
        .cloned())
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_number_string_matches_number_to_string() {
        assert_eq!(js_number_string(10.0), "10");
        assert_eq!(js_number_string(-0.0), "0");
        assert_eq!(js_number_string(1e20), "100000000000000000000");
        assert_eq!(js_number_string(1e21), "1e+21");
        assert_eq!(js_number_string(1.5e-7), "1.5e-7");
        assert_eq!(js_number_string(0.000001), "0.000001");
        assert_eq!(js_number_string(123.456), "123.456");
        assert_eq!(js_number_string(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn popular_body_writes_limit_and_offset_as_js_numbers() {
        let text = popular_body(Vec::new(), &json!({}), 1e20, 0.0);
        assert_eq!(
            text,
            r#"{"skills":[],"limit":100000000000000000000,"offset":0}"#
        );
    }
}
