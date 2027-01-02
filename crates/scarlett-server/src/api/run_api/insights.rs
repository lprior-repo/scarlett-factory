mod compile;
mod execute;
mod expression;
#[cfg(test)]
mod http_tests;
mod names;
mod parse;
mod runs;
#[cfg(test)]
mod runs_tests;
#[cfg(test)]
mod safety_tests;
mod store;
#[cfg(test)]
mod store_tests;
#[cfg(test)]
mod test_db;
#[cfg(test)]
mod tests;

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

pub const MAX_ROWS: usize = 10_000;
pub const MAX_SQL_BYTES: usize = 32 * 1024;
pub const MAX_BODY_BYTES: usize = 4_718_592;
pub const DEFAULT_PAGE_LIMIT: u32 = 20;
pub const MAX_PAGE_LIMIT: u32 = 100;
pub const MAX_PAGE_OFFSET: u32 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub org_id: String,
    pub project_id: Uuid,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct UsageWindow {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

impl UsageWindow {
    fn from_uri(uri: &axum::http::Uri) -> Result<Self, RunApiError> {
        let mut window = Self::default();
        for (key, value) in uri.query().map(urlencoded).unwrap_or_default() {
            let target = match key.as_str() {
                "startDate" => &mut window.start,
                "endDate" => &mut window.end,
                _ => continue,
            };
            if target.is_some() {
                return Err(RunApiError::InvalidSql(format!(
                    "{key} must be supplied exactly once"
                )));
            }
            let parsed = DateTime::parse_from_rfc3339(&value)
                .map_err(|_| RunApiError::InvalidSql(format!("Invalid {key}.")))?
                .with_timezone(&Utc);
            *target = Some(parsed);
        }
        if window
            .start
            .zip(window.end)
            .is_some_and(|(start, end)| start >= end)
        {
            return Err(RunApiError::InvalidSql(
                "startDate must be before endDate.".into(),
            ));
        }
        Ok(window)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub limit: u32,
    pub offset: u32,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            limit: DEFAULT_PAGE_LIMIT,
            offset: 0,
        }
    }
}

impl Page {
    pub fn new(limit: Option<i64>, offset: Option<i64>) -> Self {
        Self {
            limit: limit
                .unwrap_or(DEFAULT_PAGE_LIMIT as i64)
                .clamp(1, MAX_PAGE_LIMIT as i64) as u32,
            offset: offset.unwrap_or(0).clamp(0, MAX_PAGE_OFFSET as i64) as u32,
        }
    }

    fn from_uri(uri: &axum::http::Uri) -> Self {
        let mut limit = None;
        let mut offset = None;
        for (key, value) in uri.query().map(urlencoded).unwrap_or_default() {
            let parsed = value.parse::<i64>().ok();
            match key.as_str() {
                "page[limit]" => limit = parsed,
                "page[offset]" => offset = parsed,
                _ => {}
            }
        }
        Self::new(limit, offset)
    }
}

fn urlencoded(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    output.push(byte);
                    index += 3;
                } else {
                    output.push(bytes[index]);
                    index += 1;
                }
            }
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

#[derive(Debug)]
pub enum RunApiError {
    AuthRequired,
    AccessDenied,
    ScopeRequired,
    ProjectNotFound,
    QueryNotFound,
    RunNotFound,
    InvalidSql(String),
    QueryRejected(String),
    QueryFailed(String),
    BodyTooLarge,
    Timeout,
    Unavailable(String),
    NotImplemented(&'static str),
    Database(sqlx::Error),
    Internal(String),
}

impl fmt::Display for RunApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthRequired => write!(f, "Authentication required."),
            Self::AccessDenied => write!(f, "Access denied."),
            Self::ScopeRequired => write!(f, "Select a project with X-Scarlett-Project."),
            Self::ProjectNotFound => write!(f, "Project not found."),
            Self::QueryNotFound => write!(f, "Saved query not found."),
            Self::RunNotFound => write!(f, "Run not found."),
            Self::InvalidSql(message)
            | Self::QueryRejected(message)
            | Self::QueryFailed(message)
            | Self::Unavailable(message)
            | Self::Internal(message) => f.write_str(message),
            Self::NotImplemented(operation) => write!(f, "{operation} is not implemented"),
            Self::BodyTooLarge => write!(f, "Request body exceeds the 4.5 MiB limit"),
            Self::Timeout => write!(f, "Query exceeded the execution time limit"),
            Self::Database(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RunApiError {}

impl From<sqlx::Error> for RunApiError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

pub trait ProjectProvider: Send + Sync + 'static {
    fn resolve(&self, project_id: Uuid, org_id: String) -> BoxFuture<Result<Scope, RunApiError>>;
}

pub trait RunRecords: Send + Sync + 'static {
    fn run_usage(&self, scope: Scope, run_id: Uuid)
    -> BoxFuture<Result<Option<Value>, RunApiError>>;
    fn aggregate_usage(
        &self,
        scope: Scope,
        window: UsageWindow,
    ) -> BoxFuture<Result<Value, RunApiError>>;
    fn insight_runs(&self, scope: Scope) -> BoxFuture<Result<Vec<Value>, RunApiError>>;
}

pub trait InsightsStore: Send + Sync + 'static {
    fn list_queries(
        &self,
        scope: &Scope,
        page: Page,
    ) -> BoxFuture<Result<PageData<SavedQuery>, RunApiError>>;
    fn get_query(
        &self,
        scope: &Scope,
        id: &str,
    ) -> BoxFuture<Result<Option<SavedQuery>, RunApiError>>;
    fn save_query(
        &self,
        scope: &Scope,
        input: SaveQueryInput,
    ) -> BoxFuture<Result<SavedQuery, RunApiError>>;
    fn update_query(
        &self,
        scope: &Scope,
        id: &str,
        input: SaveQueryInput,
    ) -> BoxFuture<Result<Option<SavedQuery>, RunApiError>>;
    fn delete_query(&self, scope: &Scope, id: &str) -> BoxFuture<Result<bool, RunApiError>>;
    fn list_history(
        &self,
        scope: &Scope,
        page: Page,
    ) -> BoxFuture<Result<PageData<QueryHistory>, RunApiError>>;
    fn execute(&self, scope: &Scope, sql: &str) -> BoxFuture<Result<QueryResult, RunApiError>>;
    fn record_history(
        &self,
        scope: &Scope,
        sql: &str,
        result: &QueryResult,
    ) -> BoxFuture<Result<(), RunApiError>>;
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub sql: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueryHistory {
    pub id: String,
    pub sql: String,
    pub timestamp: String,
    pub elapsed: f64,
    pub row_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub elapsed: f64,
    pub row_count: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageData<T> {
    pub data: Vec<T>,
    pub meta: PageMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageMeta {
    pub has_more: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveQueryInput {
    pub name: String,
    pub sql: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ExecuteInput {
    pub sql: String,
}

#[derive(Clone)]
pub struct InsightsState {
    pub projects: Arc<dyn ProjectProvider>,
    pub runs: Arc<dyn RunRecords>,
    pub store: Arc<dyn InsightsStore>,
}

impl InsightsState {
    pub fn postgres(pool: PgPool) -> Self {
        let runs: Arc<dyn RunRecords> = Arc::new(runs::StoredRuns(pool.clone()));
        Self {
            projects: Arc::new(store::PostgresProjects(pool.clone())),
            store: Arc::new(store::PostgresInsightsStore::new(pool, Arc::clone(&runs))),
            runs,
        }
    }
}

pub fn routes(state: InsightsState) -> Router {
    Router::new()
        .route("/api/v1/runs/{id}/usage", get(run_usage))
        .route(
            "/api/v1/insights/queries",
            get(list_queries).post(create_query),
        )
        .route(
            "/api/v1/insights/queries/{id}",
            get(get_query).put(update_query).delete(delete_query),
        )
        .route("/api/v1/insights/execute", post(execute_query))
        .route("/api/v1/insights/history", get(list_history))
        .route("/api/v1/usage", get(usage))
        .with_state(state)
}

fn authenticate(
    state: &InsightsState,
    request: &Request<Body>,
) -> BoxFuture<Result<Scope, RunApiError>> {
    match requested_scope(request) {
        Ok((project_id, org_id)) => state.projects.resolve(project_id, org_id),
        Err(error) => Box::pin(std::future::ready(Err(error))),
    }
}

fn requested_scope(request: &Request<Body>) -> Result<(Uuid, String), RunApiError> {
    let project_id = project_header(request.headers())?.ok_or(RunApiError::ScopeRequired)?;
    if let Some(principal) = request
        .extensions()
        .get::<crate::units::contract::principal::ApiPrincipal>()
    {
        principal
            .require_user()
            .map_err(|_| RunApiError::AccessDenied)?;
        if !principal.allows_project(project_id) {
            return Err(RunApiError::ProjectNotFound);
        }
        return Ok((project_id, principal.org_id().to_owned()));
    }
    let auth = crate::units::request_auth::resolve_request_auth(request)
        .map_err(|_| RunApiError::AuthRequired)?;
    Ok((project_id, auth.org_id))
}

fn project_header(headers: &HeaderMap) -> Result<Option<Uuid>, RunApiError> {
    let mut values = headers.get_all("x-scarlett-project").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(RunApiError::InvalidSql(
            "X-Scarlett-Project must be supplied exactly once".into(),
        ));
    }
    let value = value.to_str().map_err(|_| RunApiError::ProjectNotFound)?;
    Uuid::parse_str(value)
        .map(Some)
        .map_err(|_| RunApiError::ProjectNotFound)
}

fn json_response<T: Serialize>(status: StatusCode, value: &T) -> Response {
    match serde_json::to_value(value) {
        Ok(value) => json_value_response(status, &value),
        Err(error) => {
            tracing::error!(%error, "Could not serialize insights response");
            RunApiError::Internal("Could not serialize insights response".into()).into_response()
        }
    }
}

fn json_value_response(status: StatusCode, value: &Value) -> Response {
    let mut body = String::new();
    scarlett_core::contracts::js_json::write_js_value(value, &mut body);
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

impl IntoResponse for RunApiError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::AuthRequired => (StatusCode::UNAUTHORIZED, "auth_required"),
            Self::AccessDenied => (StatusCode::FORBIDDEN, "forbidden"),
            Self::ScopeRequired => (StatusCode::BAD_REQUEST, "project_required"),
            Self::ProjectNotFound => (StatusCode::NOT_FOUND, "project_not_found"),
            Self::QueryNotFound | Self::RunNotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::InvalidSql(_) | Self::QueryRejected(_) | Self::QueryFailed(_) => {
                (StatusCode::BAD_REQUEST, "bad_request")
            }
            Self::BodyTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            Self::Timeout => (StatusCode::BAD_REQUEST, "query_timeout"),
            Self::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "insights_unavailable"),
            Self::NotImplemented(_) => (StatusCode::NOT_IMPLEMENTED, "not_implemented"),
            Self::Database(_) | Self::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "internal_error")
            }
        };
        let detail = match &self {
            Self::Database(_) | Self::Internal(_) => {
                "The request could not be completed".to_string()
            }
            _ => self.to_string(),
        };
        let request_id = Uuid::new_v4().to_string();
        let body = json!({"errors": [{"status": status.as_u16().to_string(), "title": status.canonical_reason().unwrap_or("Unknown"), "detail": detail, "code": code}], "request_id": request_id});
        let mut response = json_value_response(status, &body);
        match HeaderValue::from_str(&request_id) {
            Ok(value) => {
                response.headers_mut().insert("x-request-id", value);
            }
            Err(error) => tracing::error!(%error, "Could not encode insights request ID header"),
        }
        response
    }
}

async fn decode_body<T: for<'de> Deserialize<'de>>(
    request: Request<Body>,
) -> Result<T, RunApiError> {
    let bytes = to_bytes(request.into_body(), MAX_BODY_BYTES.saturating_mul(2))
        .await
        .map_err(|_| RunApiError::InvalidSql("Invalid request body.".into()))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(RunApiError::BodyTooLarge);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| RunApiError::InvalidSql("Invalid request body.".into()))
}

fn split_request(request: Request<Body>) -> (axum::http::Uri, Request<Body>) {
    let (parts, body) = request.into_parts();
    let uri = parts.uri.clone();
    (uri, Request::from_parts(parts, body))
}

async fn list_queries(
    State(state): State<InsightsState>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let (uri, _) = split_request(request);
    let result = state
        .store
        .list_queries(&scope, Page::from_uri(&uri))
        .await?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn create_query(
    State(state): State<InsightsState>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let (_, request) = split_request(request);
    let input: SaveQueryInput = decode_body(request).await?;
    validate_saved_query(&input)?;
    let result = state.store.save_query(&scope, input).await?;
    Ok(json_response(StatusCode::CREATED, &result))
}

async fn get_query(
    State(state): State<InsightsState>,
    Path(id): Path<String>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let result = state
        .store
        .get_query(&scope, &id)
        .await?
        .ok_or(RunApiError::QueryNotFound)?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn update_query(
    State(state): State<InsightsState>,
    Path(id): Path<String>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let (_, request) = split_request(request);
    let input: SaveQueryInput = decode_body(request).await?;
    validate_saved_query(&input)?;
    let result = state
        .store
        .update_query(&scope, &id, input)
        .await?
        .ok_or(RunApiError::QueryNotFound)?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn delete_query(
    State(state): State<InsightsState>,
    Path(id): Path<String>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    if !state.store.delete_query(&scope, &id).await? {
        return Err(RunApiError::QueryNotFound);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn execute_query(
    State(state): State<InsightsState>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let (_, request) = split_request(request);
    let input: ExecuteInput = decode_body(request).await?;
    validate_sql(&input.sql)?;
    let result = state.store.execute(&scope, &input.sql).await?;
    state
        .store
        .record_history(&scope, &input.sql, &result)
        .await?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn list_history(
    State(state): State<InsightsState>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let (uri, _) = split_request(request);
    let result = state
        .store
        .list_history(&scope, Page::from_uri(&uri))
        .await?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn run_usage(
    State(state): State<InsightsState>,
    Path(id): Path<String>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let id = id
        .parse::<ulid::Ulid>()
        .map(scarlett_runtime::api_runs::ulid_to_uuid)
        .map_err(|_| RunApiError::InvalidSql("Invalid run id.".into()))?;
    let result = state
        .runs
        .run_usage(scope, id)
        .await?
        .ok_or(RunApiError::RunNotFound)?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn usage(
    State(state): State<InsightsState>,
    request: Request<Body>,
) -> Result<Response, RunApiError> {
    let scope = authenticate(&state, &request).await?;
    let (uri, _) = split_request(request);
    let window = UsageWindow::from_uri(&uri)?;
    let result = state.runs.aggregate_usage(scope, window).await?;
    Ok(json_response(StatusCode::OK, &result))
}

fn validate_saved_query(input: &SaveQueryInput) -> Result<(), RunApiError> {
    if input.name.trim().is_empty() {
        return Err(RunApiError::InvalidSql("name must not be empty".into()));
    }
    validate_sql(&input.sql)
}

fn validate_sql(sql: &str) -> Result<(), RunApiError> {
    if sql.trim().is_empty() {
        return Err(RunApiError::InvalidSql("sql must not be empty".into()));
    }
    if sql.len() > MAX_SQL_BYTES {
        return Err(RunApiError::InvalidSql(
            "sql exceeds the 32768 byte limit".into(),
        ));
    }
    if sql.as_bytes().contains(&0) {
        return Err(RunApiError::InvalidSql(
            "sql must not contain NUL bytes".into(),
        ));
    }
    Ok(())
}

fn timestamp(value: jiff::Timestamp) -> String {
    format!("{value:.6}")
}
