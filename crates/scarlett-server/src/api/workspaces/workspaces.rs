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
use super::request_auth::{RequestAuth, RequestAuthError, resolve_request_auth};
use super::{ProjectReads, native_json, native_raw_json};
use indexmap::IndexMap;

const BODY_LIMIT: usize = 4_718_592;

#[path = "workspace-fs.rs"]
mod filesystem;
#[cfg(all(target_os = "linux", test))]
#[path = "workspace-tests.rs"]
pub(in crate::units) mod mounted_tests;
#[cfg(target_os = "linux")]
#[path = "workspace-registrations.rs"]
pub(super) mod registrations;
#[path = "../skills/skill-bundle.rs"]
pub(in crate::units) mod skill_bundle;
#[cfg(target_os = "linux")]
#[path = "workspace-skills.rs"]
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

fn number_issues(name: &str, value: &str) -> Vec<Value> {
    if valid_query_number(value) {
        Vec::new()
    } else {
        vec![number_query_issue(name, value)]
    }
}

fn integer_issues(name: &str, value: &str, minimum: f64, maximum: Option<f64>) -> Vec<Value> {
    let number = factory_js_text::js_number(Some(value));
    if !number.is_finite() {
        return vec![number_query_issue(name, value)];
    }
    let mut issues = Vec::new();
    if number.fract() != 0.0 {
        issues.push(json!({
            "field": name,
            "message": "Invalid input: expected int, received number"
        }));
    }
    if number.fract() == 0.0 && number.abs() > 9_007_199_254_740_991.0 {
        let message = if number.is_sign_negative() {
            format!(
                "Too small: expected int to be >=-{}",
                9_007_199_254_740_991u64
            )
        } else {
            format!("Too big: expected int to be <={}", 9_007_199_254_740_991u64)
        };
        issues.push(json!({"field": name, "message": message}));
    }
    if number < minimum {
        issues.push(json!({
            "field": name,
            "message": format!("Too small: expected number to be >={}", js_number_string(minimum))
        }));
    }
    if let Some(maximum) = maximum
        && number > maximum
    {
        issues.push(json!({
            "field": name,
            "message": format!("Too big: expected number to be <={}", js_number_string(maximum))
        }));
    }
    issues
}

fn popular_offset_issues(value: &str) -> Vec<Value> {
    integer_issues("offset", value, 0.0, None)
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
        if request.method() != axum::http::Method::GET {
            return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed", &request);
        }
        return filesystem::discovery(&storage, &auth, request.headers()).await;
    }
    let Some(tail) = tail.strip_prefix('/') else {
        return error(StatusCode::NOT_FOUND, "Not found", &request);
    };
    let Some((workspace_id, rest)) = tail.split_once('/') else {
        if request.method() != axum::http::Method::GET {
            return error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed", &request);
        }
        return filesystem::detail(&storage, &auth, tail, request.headers()).await;
    };
    if workspace_id.is_empty() || workspace_id == "." || workspace_id == ".." {
        return error(StatusCode::NOT_FOUND, "Workspace not found", &request);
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
    if let ("GET", "search") = (request.method().as_str(), rest) {
        let workspace_id = workspace_id.to_owned();
        return workspace_search(&storage, &auth, &workspace_id, request).await;
    }
    #[cfg(target_os = "linux")]
    if request.method() == axum::http::Method::POST && rest == "index" {
        let workspace_id = workspace_id.to_owned();
        let workspace_rest = rest.to_owned();
        return filesystem::handle(&storage, &auth, &workspace_id, &workspace_rest, request).await;
    }
    #[cfg(target_os = "linux")]
    if matches!(
        rest,
        "fs/read" | "fs/write" | "fs/list" | "fs/delete" | "fs/mkdir" | "fs/stat"
    ) {
        let workspace_id = workspace_id.to_owned();
        let workspace_rest = rest.to_owned();
        return filesystem::handle(&storage, &auth, &workspace_id, &workspace_rest, request).await;
    }
    #[cfg(target_os = "linux")]
    if request.method() == axum::http::Method::GET
        && matches!(rest, "skills-sh/search" | "skills-sh/preview")
    {
        match registrations::read(&storage, &auth, workspace_id, |_| ()).await {
            Ok(Some(())) => {}
            Ok(None) => return error(StatusCode::NOT_FOUND, "Workspace not found", &request),
            Err(cause) => return registrations::unavailable(request.headers(), cause),
        }
    }
    #[cfg(not(target_os = "linux"))]
    if request.method() == axum::http::Method::GET
        && matches!(rest, "skills-sh/search" | "skills-sh/preview")
    {
        return error(StatusCode::NOT_FOUND, "Workspace not found", &request);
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
        ("GET", "skills-sh/preview") => skills_sh_preview(request).await,
        _ => error(StatusCode::NOT_FOUND, "Not found", &request),
    }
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
    error_parts(
        &parts,
        StatusCode::BAD_REQUEST,
        "Workspace does not have search configured",
    )
}

#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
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
            return Ok(Err(reason));
        }
        let hits = checkout.search_workspace_keywords(&query, top_k, min_score)?;
        Ok(Ok(hits.into_iter().map(|hit| {
            let mut result = json!({"id": hit.id, "content": hit.content, "score": hit.score, "scoreDetails": {"bm25": hit.score}});
            if let Some((start, end)) = hit.line_range {
                result["lineRange"] = json!({"start": start, "end": end});
            }
            result
        }).collect::<Vec<_>>()))
    }).await;
    let results = match outcomes {
        Ok(Some(Ok(Err(reason)))) => {
            return error_parts(parts, StatusCode::INTERNAL_SERVER_ERROR, reason);
        }
        Ok(Some(Ok(Ok(results)))) => results,
        Ok(Some(Err(scarlett_runtime::session_runtime::workspace_fs::FsError::Limit))) => {
            return error_parts(
                parts,
                StatusCode::SERVICE_UNAVAILABLE,
                "Workspace search resource limit exceeded",
            );
        }
        Ok(Some(Err(cause))) => return filesystem::failure(cause, "", &parts.headers),
        Ok(None) => return error_parts(parts, StatusCode::NOT_FOUND, "Workspace not found"),
        Err(cause) => return registrations::unavailable(&parts.headers, cause),
    };
    ok_parts(
        json!({"results": results, "query": search, "mode": mode}),
        parts,
    )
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
    if rest == "skills-sh/install"
        && value.get("mount").is_some()
        && let Some(issue) = string_field_issue(&value, "mount")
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
pub(in crate::units) struct SkillsRegistry(pub String);

pub(super) fn editor_registry_enabled(request: &Request) -> bool {
    request.extensions().get::<SkillsRegistry>().is_some()
        || matches!(
            crate::launch_environment::var("SCARLETT_SKILLS_SH_ENABLED").as_deref(),
            Some("true" | "1")
        )
}

pub(in crate::units) fn skills_base(request: &Request) -> &str {
    request
        .extensions()
        .get::<SkillsRegistry>()
        .map_or(SKILLS_SH_API_URL, |base| &base.0)
}

pub(in crate::units) fn skills_base_parts(parts: &axum::http::request::Parts) -> &str {
    parts
        .extensions
        .get::<SkillsRegistry>()
        .map_or(SKILLS_SH_API_URL, |base| &base.0)
}

#[derive(Clone)]
pub(super) struct SkillsRegistryGitHub {
    pub api: String,
    pub raw: String,
}

pub(super) fn skills_registry_github(request: &Request) -> (&str, &str) {
    request.extensions().get::<SkillsRegistryGitHub>().map_or(
        (
            "https://api.github.com",
            "https://raw.githubusercontent.com",
        ),
        |base| (base.api.as_str(), base.raw.as_str()),
    )
}

pub(in crate::units) async fn skills_sh_search(request: Request) -> Response {
    skills_sh_search_with_limit(request, None).await
}

pub(in crate::units) async fn skills_sh_search_with_limit(
    request: Request,
    limit_maximum: Option<f64>,
) -> Response {
    let Some(search) = query(&request, "q") else {
        return invalid_query(vec![missing_query_issue("q")], &request);
    };
    if let Some(limit) = query(&request, "limit") {
        let issues = match limit_maximum {
            Some(maximum) => integer_issues("limit", &limit, 1.0, Some(maximum)),
            None => number_issues("limit", &limit),
        };
        if !issues.is_empty() {
            return invalid_query(issues, &request);
        }
    }
    if search.trim().encode_utf16().count() < 2 {
        let mut data = IndexMap::new();
        data.insert(js_units("count"), JsValue::Number(0.0));
        let body = search_body(&search, Vec::new(), &JsValue::Object(data))
            .map_err(|message| UpstreamError::Failed(js_units(&message)));
        return match body {
            Ok(body) => native_raw_json(StatusCode::OK, body, request.headers()),
            Err(UpstreamError::Failed(message)) => native_raw_json(
                StatusCode::BAD_GATEWAY,
                format!(r#"{{"error":{}}}"#, json_string_literal(&message)),
                request.headers(),
            ),
            Err(error) => upstream_error_timeout(error, SKILLS_SH_TIMEOUT, &request),
        };
    }
    let url = format!(
        "{}/api/search?q={}&limit={}",
        skills_base(&request),
        encode_uri_component(&search),
        js_number_string(number_param(&request, "limit", 10.0))
    );
    skills_sh_get(&url, Duration::from_secs(10), request, |data| {
        let skills = skill_list(data)?;
        search_body(&search, skills, data)
    })
    .await
}

pub(super) async fn skills_sh_popular(request: Request) -> Response {
    skills_sh_popular_with_limit(request, 200.0, true).await
}

pub(in crate::units) async fn skills_sh_popular_with_limit(
    request: Request,
    limit_maximum: f64,
    offset_is_integer: bool,
) -> Response {
    let mut issues = query(&request, "limit")
        .map(|limit| integer_issues("limit", &limit, 1.0, Some(limit_maximum)))
        .unwrap_or_default();
    if let Some(offset) = query(&request, "offset") {
        issues.extend(if offset_is_integer {
            popular_offset_issues(&offset)
        } else {
            number_issues("offset", &offset)
        });
    }
    if !issues.is_empty() {
        return invalid_query(issues, &request);
    }
    let limit = number_param(&request, "limit", 10.0);
    let offset = number_param(&request, "offset", 0.0);
    match popular_window(skills_base(&request), limit, offset).await {
        Ok(text) => native_raw_json(StatusCode::OK, text, request.headers()),
        Err(failure) => upstream_error_timeout(failure, Duration::from_secs(30), &request),
    }
}

async fn popular_window(base: &str, limit: f64, offset: f64) -> Result<String, UpstreamError> {
    const PAGE_SIZE: f64 = 200.0;
    let page = (offset / PAGE_SIZE).floor();
    let skip = (offset % PAGE_SIZE) as usize;
    let end = skip as f64 + limit.min(PAGE_SIZE);
    let data = popular_page(base, page).await?;
    let count = response_count(&data, "total").map_err(invalid_registry_response)?;
    let has_more = data
        .get("hasMore")
        .and_then(|value| match value {
            JsValue::Bool(value) => Some(*value),
            _ => None,
        })
        .ok_or_else(|| invalid_registry_response("Invalid hasMore".to_owned()))?;
    let JsValue::Number(total) = count else {
        return Err(invalid_registry_response("Invalid total".to_owned()));
    };
    let has_more = matches!(data.get("hasMore"), Some(JsValue::Bool(true)));
    let mut skills = skill_list(&data).map_err(invalid_registry_response)?;
    if end > PAGE_SIZE && has_more {
        let next = popular_page(base, page + 1.0).await?;
        skills.extend(skill_list(&next).map_err(invalid_registry_response)?);
    }
    let skills = skills
        .into_iter()
        .skip(skip)
        .take(end as usize - skip)
        .collect();
    Ok(popular_body(skills, JsValue::Number(total), limit, offset))
}

async fn popular_page(base: &str, page: f64) -> Result<JsValue, UpstreamError> {
    let url = format!("{base}/api/skills/all-time/{}", js_number_string(page));
    fetch_skills_sh(&url, POPULAR_SKILLS_SH_TIMEOUT).await
}

fn invalid_registry_response(message: String) -> UpstreamError {
    UpstreamError::Failed(js_units(&message))
}

pub(in crate::units) async fn skills_sh_preview(request: Request) -> Response {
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
    let base = skills_base(&request).to_owned();
    match skill_bundle::preview_skills_sh(&base, &owner, &repo, &skill_name).await {
        Ok(content) => native_json(
            StatusCode::OK,
            json!({"content":content}),
            request.headers(),
        ),
        Err(failure) => match failure {
            skill_bundle::PreviewError::Missing => error(
                StatusCode::NOT_FOUND,
                format!("Could not find skill \"{skill_name}\" for {owner}/{repo}"),
                &request,
            ),
            skill_bundle::PreviewError::Empty => error(
                StatusCode::NOT_FOUND,
                format!("No content available for skill \"{skill_name}\""),
                &request,
            ),
            skill_bundle::PreviewError::Upstream(failure) => {
                upstream_error_timeout(failure, SKILLS_SH_TIMEOUT, &request)
            }
        },
    }
}

const SKILLS_SH_API_URL: &str = "https://skills.sh";
const GITHUB_API_URL: &str = "https://api.github.com";
const GITHUB_RAW_URL: &str = "https://raw.githubusercontent.com";
const SKILLS_SH_TIMEOUT: Duration = Duration::from_secs(10);
const POPULAR_SKILLS_SH_TIMEOUT: Duration = Duration::from_secs(30);
static SKILLS_SH_CLIENT: LazyLock<Result<reqwest::Client, ()>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("scarlett-factory/1.0")
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ())
});

pub(in crate::units) enum UpstreamError {
    Status(StatusCode),
    Timeout,
    Failed(Vec<u16>),
    Missing,
}

pub(in crate::units) fn preview_content(raw: &str) -> String {
    let content = strip_frontmatter(raw);
    let trimmed = content.trim();
    if trimmed.is_empty() {
        raw.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn strip_frontmatter(raw: &str) -> &str {
    let rest = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let Some(after_open) = rest.strip_prefix("---") else {
        return raw;
    };
    let Some(after_open) = after_open
        .strip_prefix("\r\n")
        .or_else(|| after_open.strip_prefix('\n'))
    else {
        return raw;
    };
    let mut offset = 0;
    let mut previous_ended_line = false;
    for line in after_open.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let closing = previous_ended_line && body.trim_end_matches([' ', '\t']) == "---";
        previous_ended_line = line.ends_with('\n');
        offset += line.len();
        if closing {
            return &after_open[offset..];
        }
    }
    raw
}

pub(in crate::units) fn upstream_message(failure: &UpstreamError, timeout: Duration) -> String {
    match failure {
        UpstreamError::Timeout => format!(
            "Skills API timed out after {}s",
            js_number_string(timeout.as_secs_f64())
        ),
        UpstreamError::Status(status) => format!(
            "Skills API error: {} {}",
            status.as_u16(),
            status.canonical_reason().unwrap_or("")
        ),
        UpstreamError::Missing => "Skills API error: 404 Not Found".to_owned(),
        UpstreamError::Failed(message) => {
            format!(
                "Skills API request failed: {}",
                String::from_utf16_lossy(message)
            )
        }
    }
}

pub(in crate::units) async fn registry_bytes(
    url: &str,
    timeout: Duration,
) -> Result<Vec<u8>, UpstreamError> {
    const MAX_RESPONSE: usize = 8 * 1024 * 1024;
    tokio::time::timeout(timeout, async {
        let client = SKILLS_SH_CLIENT
            .as_ref()
            .map_err(|_| UpstreamError::Failed(js_units("HTTP client initialization failed")))?;
        let mut response = client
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
    .map_err(|_| UpstreamError::Timeout)?
}

pub(in crate::units) async fn skills_sh_bytes(
    url: &str,
    timeout: Duration,
) -> Result<Vec<u8>, UpstreamError> {
    match registry_bytes(url, timeout).await {
        Err(UpstreamError::Status(StatusCode::NOT_FOUND)) => Err(UpstreamError::Missing),
        result => result,
    }
}

pub(super) async fn fetch_skills_sh(
    url: &str,
    timeout: Duration,
) -> Result<JsValue, UpstreamError> {
    let bytes = skills_sh_bytes(url, timeout).await?;
    factory_js_text::json_value(&bytes).map_err(UpstreamError::Failed)
}

pub(in crate::units) fn upstream_status(failure: &UpstreamError) -> StatusCode {
    match failure {
        UpstreamError::Timeout => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::BAD_GATEWAY,
    }
}

pub(in crate::units) fn upstream_error_timeout(
    failure: UpstreamError,
    timeout: Duration,
    request: &Request,
) -> Response {
    let status = upstream_status(&failure);
    error(status, upstream_message(&failure, timeout), request)
}

async fn skills_sh_get(
    url: &str,
    timeout: Duration,
    request: Request,
    body: impl FnOnce(&JsValue) -> Result<String, String>,
) -> Response {
    let data = match fetch_skills_sh(url, timeout).await {
        Ok(data) => data,
        Err(failure) => {
            let status = upstream_status(&failure);
            return error(status, upstream_message(&failure, timeout), &request);
        }
    };
    match body(&data) {
        Ok(text) => native_raw_json(StatusCode::OK, text, request.headers()),
        Err(message) => error(StatusCode::BAD_GATEWAY, message, &request),
    }
}

fn number_param(request: &Request, name: &str, default: f64) -> f64 {
    query(request, name).map_or(default, |value| {
        factory_js_text::js_number(Some(value.as_str()))
    })
}

pub(in crate::units) fn encode_uri_component(value: &str) -> String {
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

fn skill_entry(entry: &JsValue) -> Result<JsValue, String> {
    if matches!(entry, JsValue::Null) {
        return Err("Cannot read properties of null (reading 'skillId')".to_owned());
    }
    let slug = match entry.get("skillId") {
        Some(JsValue::String(text)) => String::from_utf16_lossy(text).replace(':', ""),
        _ => String::new(),
    };
    let mut skill = IndexMap::new();
    for (output, input) in [
        ("id", "skillId"),
        ("name", "skillId"),
        ("installs", "installs"),
        ("topSource", "source"),
    ] {
        let Some(value) = entry.get(input) else {
            return Err(format!("Skills API skill is missing {input}"));
        };
        let valid = match input {
            "skillId" | "name" | "source" => matches!(value, JsValue::String(_)),
            "installs" => {
                matches!(value, JsValue::Number(number) if number.is_finite() && *number >= 0.0)
            }
            _ => true,
        };
        if !valid {
            return Err(format!("Skills API skill has invalid {input}"));
        }
        if matches!(output, "id" | "name") {
            skill.insert(js_units(output), JsValue::String(js_units(&slug)));
        } else {
            skill.insert(js_units(output), value.clone());
        }
    }
    Ok(JsValue::Object(skill))
}

fn skill_list(data: &JsValue) -> Result<Vec<JsValue>, String> {
    if matches!(data, JsValue::Null) {
        return Err("Cannot read properties of null (reading 'skills')".to_owned());
    }
    let entries = data.get("skills");
    match entries {
        Some(JsValue::Array(entries)) => entries.iter().map(skill_entry).collect(),
        Some(JsValue::Null) => Err("Cannot read properties of null (reading 'map')".to_owned()),
        None => Err("Cannot read properties of undefined (reading 'map')".to_owned()),
        Some(_) => Err("data.skills.map is not a function".to_owned()),
    }
}

fn response_count(data: &JsValue, field: &str) -> Result<JsValue, String> {
    let Some(value) = data.get(field) else {
        return Err(format!("Skills API response is missing {field}"));
    };
    if !matches!(value, JsValue::Number(number) if number.is_finite() && *number >= 0.0) {
        return Err(format!("Skills API response has invalid {field}"));
    }
    Ok(value.clone())
}

fn search_body(search: &str, skills: Vec<JsValue>, data: &JsValue) -> Result<String, String> {
    let count = response_count(data, "count")?;
    let mut body = IndexMap::new();
    body.insert(js_units("query"), JsValue::String(js_units(search)));
    body.insert(js_units("searchType"), JsValue::String(js_units("query")));
    body.insert(js_units("skills"), JsValue::Array(skills));
    body.insert(js_units("count"), count);
    Ok(json_stringify(&JsValue::Object(body)))
}

fn popular_body(skills: Vec<JsValue>, count: JsValue, limit: f64, offset: f64) -> String {
    let mut body = IndexMap::new();
    body.insert(js_units("skills"), JsValue::Array(skills));
    body.insert(js_units("count"), count);
    body.insert(js_units("limit"), JsValue::Number(limit));
    body.insert(js_units("offset"), JsValue::Number(offset));
    json_stringify(&JsValue::Object(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popular_body_writes_limit_and_offset_as_js_numbers() {
        let text = popular_body(Vec::new(), JsValue::Number(0.0), 1e20, 0.0);
        assert_eq!(
            text,
            r#"{"skills":[],"count":0,"limit":100000000000000000000,"offset":0}"#
        );
    }
}
