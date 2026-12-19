use axum::body::to_bytes;
use axum::extract::{Extension, Request};
use axum::http::StatusCode;
use axum::response::Response;
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use std::sync::LazyLock;
use std::time::Duration;

use super::factory_js_text::{
    self, JsValue, js_number_string, js_units, json_string_literal, json_stringify,
};
use super::factory_mastra_api_observability::media;
use super::factory_request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};
use super::{ProjectReads, native_json, native_raw_json};
use indexmap::IndexMap;

const BODY_LIMIT: usize = 4_718_592;

#[path = "factory-mastra-api-workspace-fs.rs"]
mod filesystem;
#[cfg(all(target_os = "linux", test))]
#[path = "factory-mastra-api-workspace-tests.rs"]
mod mounted_tests;
#[cfg(target_os = "linux")]
#[path = "factory-mastra-api-workspace-registrations.rs"]
pub(super) mod registrations;
#[path = "factory-skill-bundle.rs"]
pub(super) mod skill_bundle;
#[cfg(target_os = "linux")]
#[path = "factory-mastra-api-workspace-skills.rs"]
pub(super) mod workspace_skills;

fn query(request: &Request, name: &str) -> Option<String> {
    let pairs = super::query_pairs(request)?;
    pairs
        .into_iter()
        .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
}

fn error_response(
    status: StatusCode,
    message: impl Into<String>,
    headers: &axum::http::HeaderMap,
) -> Response {
    native_json(status, json!({"error": message.into()}), headers)
}

fn error(status: StatusCode, message: impl Into<String>, request: &Request) -> Response {
    error_response(status, message, request.headers())
}
fn issues_response(message: &str, issues: Vec<Value>, headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": message, "issues": issues}),
        headers,
    )
}

fn invalid_query(issues: Vec<Value>, request: &Request) -> Response {
    issues_response("Invalid query parameters", issues, request.headers())
}

fn invalid_query_parts(parts: &axum::http::request::Parts, issues: Vec<Value>) -> Response {
    issues_response("Invalid query parameters", issues, &parts.headers)
}

fn error_parts(
    parts: &axum::http::request::Parts,
    status: StatusCode,
    message: impl Into<String>,
) -> Response {
    error_response(status, message, &parts.headers)
}

fn ok_parts(body: Value, parts: &axum::http::request::Parts) -> Response {
    native_json(StatusCode::OK, body, &parts.headers)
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
    issues_response("Invalid request body", issues, &parts.headers)
}

fn received_type(value: Option<&Value>) -> &'static str {
    match value {
        Some(Value::String(_)) => "string",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
        None => "undefined",
    }
}

fn string_field_issue(value: &Value, field: &str) -> Option<Value> {
    let received = received_type(value.get(field));
    if received == "string" {
        return None;
    }
    Some(json!({
        "field": field,
        "message": format!("Invalid input: expected string, received {received}")
    }))
}

#[cfg(not(target_os = "linux"))]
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
    error_response(status, message, &parts.headers)
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(RequestAuthError::AuthRequired) => {
            return error(StatusCode::UNAUTHORIZED, "unauthorized", &request);
        }
        Err(RequestAuthError::OrgRequired) => {
            return error(StatusCode::FORBIDDEN, "Organization required", &request);
        }
    };
    let Some(tail) = request.uri().path().strip_prefix("/api/workspaces") else {
        return error(StatusCode::NOT_FOUND, "Not found", &request);
    };
    if tail.is_empty() || tail == "/" {
        return filesystem::discovery(&storage, &auth, request.headers()).await;
    }
    let Some(tail) = tail.strip_prefix('/') else {
        return error(StatusCode::NOT_FOUND, "Not found", &request);
    };
    let Some((workspace_id, rest)) = tail.split_once('/') else {
        return filesystem::detail(&storage, &auth, tail, request.headers()).await;
    };
    if workspace_id.is_empty() || workspace_id == "." || workspace_id == ".." {
        return error(StatusCode::NOT_FOUND, "Workspace not found", &request);
    }
    if let Some(operation) = filesystem::Route::match_route(request.method(), rest) {
        let workspace_id = workspace_id.to_owned();
        return filesystem::handle(&storage, &auth, &workspace_id, operation, request).await;
    }
    #[cfg(target_os = "linux")]
    if request.method() == axum::http::Method::GET
        && (matches!(rest, "skills" | "skills/search") || rest.starts_with("skills/"))
    {
        let workspace_id = workspace_id.to_owned();
        let workspace_rest = rest.to_owned();
        return workspace_skills::handle(&storage, &auth, &workspace_id, &workspace_rest, request)
            .await;
    }
    match (request.method().as_str(), rest) {
        ("GET", "search") => {
            let workspace_id = workspace_id.to_owned();
            return workspace_search(&storage, &auth, &workspace_id, request).await;
        }
        ("POST", "index") => {
            let workspace_id = workspace_id.to_owned();
            return workspace_index(&storage, &auth, &workspace_id, request).await;
        }
        _ => {}
    }
    let rest = rest.to_owned();
    if request.method() == axum::http::Method::POST
        && matches!(
            rest.as_str(),
            "skills-sh/install" | "skills-sh/remove" | "skills-sh/update"
        )
    {
        let id = workspace_id.to_owned();
        return skills_sh_mutation(&storage, &auth, &id, request, &rest).await;
    }
    route(request, &rest).await
}

async fn route(request: Request, rest: &str) -> Response {
    match (request.method().as_str(), rest) {
        #[cfg(not(target_os = "linux"))]
        ("GET", "skills") => ok(json!({"skills": [], "isSkillsConfigured": false}), &request),
        #[cfg(not(target_os = "linux"))]
        ("GET", "skills/search") => skills_search(request),
        #[cfg(not(target_os = "linux"))]
        ("GET", path) if path.starts_with("skills/") => error(
            StatusCode::NOT_FOUND,
            "No workspace with skills configured",
            &request,
        ),
        ("GET", "skills-sh/search") => skills_sh_search(request).await,
        ("GET", "skills-sh/popular") => skills_sh_popular(request).await,
        ("GET", "skills-sh/preview") => skills_sh_preview(request, false).await,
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

fn string_fields_issues(value: &Value, fields: &[&str]) -> Vec<Value> {
    fields
        .iter()
        .filter_map(|field| string_field_issue(value, field))
        .collect()
}

#[cfg(not(target_os = "linux"))]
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

async fn workspace_search(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    let raw = parts.uri.query();
    if raw.is_some_and(|raw| raw.len() > 8192) {
        return error_parts(
            &parts,
            StatusCode::URI_TOO_LONG,
            "Workspace query is too large",
        );
    }
    let params = super::factory_hono_query::project(raw, &["query", "topK", "mode", "minScore"]);
    let mut issues = Vec::new();
    let search = match params.get("query").map(Vec::as_slice) {
        Some([value]) => value.as_str().to_owned(),
        Some(_) => {
            issues.push(json!({"field": "query", "message": "Invalid input: expected string, received array"}));
            String::new()
        }
        None => {
            issues.push(missing_query_issue("query"));
            String::new()
        }
    };
    let mut top_k = 5.0;
    match params.get("topK").map(Vec::as_slice) {
        None => {}
        Some([value]) if valid_query_number(value) => {
            top_k = factory_js_text::js_number(Some(value))
        }
        Some([value]) => issues.push(number_query_issue("topK", value)),
        Some(_) => issues.push(number_query_issue("topK", "NaN")),
    }
    let mut min_score = 0.0;
    let mode = match params.get("mode").map(Vec::as_slice) {
        None => "bm25",
        Some([value]) if matches!(value.as_str(), "bm25" | "vector" | "hybrid") => value.as_str(),
        Some(_) => {
            issues.push(json!({
                "field": "mode",
                "message": "Invalid option: expected one of \"bm25\"|\"vector\"|\"hybrid\""
            }));
            "bm25"
        }
    };
    match params.get("minScore").map(Vec::as_slice) {
        None => {}
        Some([value]) if valid_query_number(value) => {
            min_score = factory_js_text::js_number(Some(value))
        }
        Some([value]) => issues.push(number_query_issue("minScore", value)),
        Some(_) => issues.push(number_query_issue("minScore", "NaN")),
    }
    if !issues.is_empty() {
        return invalid_query_parts(&parts, issues);
    }
    if search.is_empty() {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Search query is required");
    }
    #[cfg(target_os = "linux")]
    if storage.bm25_search {
        return search_registered(storage, auth, id, &parts, &search, mode, top_k, min_score).await;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (storage, auth, id, top_k, min_score);
    ok_parts(
        json!({"results": [], "query": search, "mode": mode}),
        &parts,
    )
}

#[cfg(target_os = "linux")]
async fn search_registered(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    parts: &axum::http::request::Parts,
    search: &str,
    mode: &str,
    top_k: f64,
    min_score: f64,
) -> Response {
    let unsupported = match mode {
        "vector" => Some("Vector search requires vector configuration."),
        "hybrid" => Some("Hybrid search requires both vector and BM25 configuration."),
        _ => None,
    };
    let query = search.to_owned();
    let outcomes = registrations::read(storage, auth, id, move |checkout| {
        if let Some(reason) = unsupported {
            return Err(reason);
        }
        let hits = checkout.search_keywords(&query, top_k, min_score);
        Ok(hits.into_iter().map(|hit| {
            let mut result = json!({"id": hit.id, "content": hit.content, "score": hit.score, "scoreDetails": {"bm25": hit.score}});
            if let Some((start, end)) = hit.line_range {
                result["lineRange"] = json!({"start": start, "end": end});
            }
            result
        }).collect::<Vec<_>>())
    }).await;
    let results = match outcomes {
        Ok(Some(Ok(results))) => results,
        Ok(Some(Err(reason))) => {
            return error_parts(parts, StatusCode::INTERNAL_SERVER_ERROR, reason);
        }
        Ok(None) => Vec::new(),
        Err(cause) => return registrations::unavailable(&parts.headers, cause),
    };
    ok_parts(
        json!({"results": results, "query": search, "mode": mode}),
        parts,
    )
}

fn index_body_issues(value: Option<&Value>) -> Vec<Value> {
    let Some(value @ Value::Object(_)) = value else {
        let received = received_type(value);
        return vec![
            json!({"field": "root", "message": format!("Invalid input: expected object, received {received}")}),
        ];
    };
    let mut issues = string_fields_issues(value, &["path", "content"]);
    if let Some(metadata) = value
        .get("metadata")
        .filter(|metadata| !metadata.is_object())
    {
        let received = received_type(Some(metadata));
        issues.push(json!({"field": "metadata", "message": format!("Invalid input: expected record, received {received}")}));
    }
    issues
}

async fn workspace_index(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return body_error(
            &parts,
            StatusCode::PAYLOAD_TOO_LARGE,
            "Invalid request body",
        );
    };
    let value = match media::parse(&parts.headers, bytes).await {
        Ok(value) => value,
        Err(message) => return media::bad_request(&parts.headers, message),
    };
    let issues = index_body_issues(value.as_ref());
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if value
        .as_ref()
        .and_then(|value| value.get("path"))
        .and_then(Value::as_str)
        == Some("")
    {
        return body_error(
            &parts,
            StatusCode::BAD_REQUEST,
            "Path and content are required",
        );
    }
    #[cfg(target_os = "linux")]
    if storage.bm25_search {
        return index_registered(storage, auth, id, &parts, value).await;
    } else {
        match registrations::read(storage, auth, id, |_| ()).await {
            Ok(Some(())) => {
                return body_error(
                    &parts,
                    StatusCode::BAD_REQUEST,
                    "Workspace does not have search configured",
                );
            }
            Ok(None) => {}
            Err(cause) => return registrations::unavailable(&parts.headers, cause),
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (storage, auth, id);
    body_error(&parts, StatusCode::NOT_FOUND, "No workspace configured")
}

#[cfg(target_os = "linux")]
async fn index_registered(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    parts: &axum::http::request::Parts,
    value: Option<Value>,
) -> Response {
    let Some(Value::Object(mut body)) = value else {
        return invalid_body(parts, index_body_issues(None));
    };
    let (Some(Value::String(path)), Some(Value::String(content))) =
        (body.swap_remove("path"), body.swap_remove("content"))
    else {
        return invalid_body(parts, index_body_issues(Some(&Value::Object(body))));
    };
    let target = path.clone();
    match registrations::read(storage, auth, id, move |checkout| {
        checkout.index_keyword_document(target, content)
    })
    .await
    {
        Ok(Some(Ok(()))) => ok_parts(json!({"success": true, "path": path}), parts),
        Ok(Some(Err(cause))) => filesystem::failure(cause, &path, &parts.headers),
        Ok(None) => body_error(parts, StatusCode::NOT_FOUND, "No workspace configured"),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

#[cfg(not(target_os = "linux"))]
fn skills_search(request: Request) -> Response {
    let search = match required_search_query(&request) {
        Ok(search) => search,
        Err(response) => return response,
    };
    ok(json!({"results": [], "query": search}), &request)
}

async fn skills_sh_mutation(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
    rest: &str,
) -> Response {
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
    #[cfg(target_os = "linux")]
    return workspace_skills::install::handle(storage, auth, id, rest, value, &parts).await;
    #[cfg(not(target_os = "linux"))]
    body_error(&parts, StatusCode::NOT_FOUND, "Workspace not found")
}

#[derive(Clone)]
pub(super) struct SkillsRegistry(pub String);

pub(super) fn editor_registry_enabled(request: &Request) -> bool {
    request.extensions().get::<SkillsRegistry>().is_some()
        || matches!(
            crate::launch_environment::var("SCARLETT_SKILLS_SH_ENABLED").as_deref(),
            Some("true" | "1")
        )
}

pub(super) fn skills_base(request: &Request) -> &str {
    request
        .extensions()
        .get::<SkillsRegistry>()
        .map_or(SKILLS_SH_API_URL, |base| &base.0)
}

pub(super) async fn skills_sh_search(request: Request) -> Response {
    let Some(search) = query(&request, "q") else {
        return invalid_query(vec![missing_query_issue("q")], &request);
    };
    if let Some(limit) = query(&request, "limit")
        && !valid_query_number(&limit)
    {
        return invalid_query(vec![number_query_issue("limit", &limit)], &request);
    }
    let url = format!(
        "{}/api/skills?query={}&pageSize={}",
        skills_base(&request),
        encode_uri_component(&search),
        js_number_string(number_param(&request, "limit", 10.0))
    );
    skills_sh_get(&url, request, |data| {
        Ok(search_body(&search, skill_list(data)?, data))
    })
    .await
}

pub(super) async fn skills_sh_popular(request: Request) -> Response {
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
        "{}/api/skills/top?pageSize={}&page={}",
        skills_base(&request),
        js_number_string(limit),
        js_number_string(page)
    );
    skills_sh_get(&url, request, |data| {
        Ok(popular_body(skill_list(data)?, data, limit, offset))
    })
    .await
}

pub(super) async fn skills_sh_preview(request: Request, editor: bool) -> Response {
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
        "{}/api/skills/{}/{}/{}/content",
        skills_base(&request),
        encode_uri_component(&owner),
        encode_uri_component(&repo),
        encode_uri_component(&skill_name)
    );
    let data = match fetch_skills_sh(&url).await {
        Ok(data) => data,
        Err(UpstreamError::Status(status)) if !editor || status == StatusCode::NOT_FOUND => {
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
    let mut body = IndexMap::new();
    body.insert(js_units("content"), content);
    native_raw_json(
        StatusCode::OK,
        json_stringify(&JsValue::Object(body)),
        request.headers(),
    )
}

const SKILLS_SH_API_URL: &str = "https://skills-api-production.up.railway.app";
const SKILLS_SH_TIMEOUT: Duration = Duration::from_secs(10);
static SKILLS_SH_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
});

pub(super) enum UpstreamError {
    Status(StatusCode),
    Failed(Vec<u16>),
}

pub(super) async fn registry_bytes(url: &str, timeout: Duration) -> Result<Vec<u8>, UpstreamError> {
    const MAX_RESPONSE: usize = 8 * 1024 * 1024;
    tokio::time::timeout(timeout, async {
        let mut response = SKILLS_SH_CLIENT
            .get(url)
            .send()
            .await
            .map_err(|_| UpstreamError::Failed(js_units("fetch failed")))?;
        if !response.status().is_success() {
            return Err(UpstreamError::Status(response.status()));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| UpstreamError::Failed(js_units("terminated")))?
        {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return Err(UpstreamError::Failed(js_units(
                    "Skills API response too large",
                )));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| UpstreamError::Failed(js_units("This operation was aborted")))?
}

async fn fetch_skills_sh(url: &str) -> Result<JsValue, UpstreamError> {
    let bytes = registry_bytes(url, SKILLS_SH_TIMEOUT).await?;
    factory_js_text::json_value(&bytes).map_err(UpstreamError::Failed)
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
        UpstreamError::Failed(message) => native_raw_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!(r#"{{"error":{}}}"#, json_string_literal(&message)),
            request.headers(),
        ),
    }
}

async fn skills_sh_get(
    url: &str,
    request: Request,
    body: impl FnOnce(&JsValue) -> Result<String, String>,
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

pub(super) fn encode_uri_component(value: &str) -> String {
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

fn copy_present(into: &mut IndexMap<Vec<u16>, JsValue>, source: &JsValue, pairs: &[(&str, &str)]) {
    for (key, field) in pairs {
        if let Some(value) = source.get(field) {
            into.insert(js_units(key), value.clone());
        }
    }
}

fn skill_entry(entry: &JsValue) -> Result<JsValue, String> {
    if matches!(entry, JsValue::Null) {
        return Err("Cannot read properties of null (reading 'skillId')".to_owned());
    }
    let mut skill = IndexMap::new();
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
    Ok(JsValue::Object(skill))
}

fn skill_list(data: &JsValue) -> Result<Vec<JsValue>, String> {
    if matches!(data, JsValue::Null) {
        return Err("Cannot read properties of null (reading 'skills')".to_owned());
    }
    match data.get("skills") {
        Some(JsValue::Array(entries)) => entries.iter().map(skill_entry).collect(),
        Some(JsValue::Null) => Err("Cannot read properties of null (reading 'map')".to_owned()),
        None => Err("Cannot read properties of undefined (reading 'map')".to_owned()),
        Some(_) => Err("data.skills.map is not a function".to_owned()),
    }
}

fn search_body(search: &str, skills: Vec<JsValue>, data: &JsValue) -> String {
    let mut body = IndexMap::new();
    body.insert(js_units("query"), JsValue::String(js_units(search)));
    body.insert(js_units("searchType"), JsValue::String(js_units("query")));
    body.insert(js_units("skills"), JsValue::Array(skills));
    copy_present(&mut body, data, &[("count", "total")]);
    json_stringify(&JsValue::Object(body))
}

fn popular_body(skills: Vec<JsValue>, data: &JsValue, limit: f64, offset: f64) -> String {
    let mut body = IndexMap::new();
    body.insert(js_units("skills"), JsValue::Array(skills));
    copy_present(&mut body, data, &[("count", "total")]);
    body.insert(js_units("limit"), JsValue::Number(limit));
    body.insert(js_units("offset"), JsValue::Number(offset));
    json_stringify(&JsValue::Object(body))
}

fn first_truthy(data: &JsValue, keys: &[&str]) -> Result<Option<JsValue>, String> {
    if matches!(data, JsValue::Null) {
        return Err("Cannot read properties of null (reading 'instructions')".to_owned());
    }
    Ok(keys
        .iter()
        .filter_map(|key| data.get(key))
        .find(|value| is_truthy(value))
        .cloned())
}

fn is_truthy(value: &JsValue) -> bool {
    match value {
        JsValue::Null => false,
        JsValue::Bool(flag) => *flag,
        JsValue::Number(number) => *number != 0.0,
        JsValue::String(units) => !units.is_empty(),
        JsValue::Array(_) | JsValue::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popular_body_writes_limit_and_offset_as_js_numbers() {
        let text = popular_body(Vec::new(), &JsValue::Object(IndexMap::new()), 1e20, 0.0);
        assert_eq!(
            text,
            r#"{"skills":[],"limit":100000000000000000000,"offset":0}"#
        );
    }
}
