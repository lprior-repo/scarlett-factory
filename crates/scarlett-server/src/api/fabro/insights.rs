#![forbid(unsafe_code)]

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::postgres::{PgPool, PgRow};
use sqlx::{Column, Connection, Executor, PgConnection, Row, TypeInfo, ValueRef};
use uuid::Uuid;

pub const MAX_ROWS: usize = 10_000;
pub const MAX_SQL_BYTES: usize = 32 * 1024;
pub const MAX_BODY_BYTES: usize = 4_718_592;
pub const DEFAULT_PAGE_LIMIT: u32 = 20;
pub const MAX_PAGE_LIMIT: u32 = 100;
pub const MAX_PAGE_OFFSET: u32 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Scope {
    pub org_id: Uuid,
    pub project_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub user_id: Uuid,
    pub org_id: Uuid,
    pub project_ids: Arc<[Uuid]>,
    pub default_project_id: Option<Uuid>,
    pub is_superadmin: bool,
}

impl Principal {
    pub fn resolve_scope(&self, requested: Option<Uuid>) -> Result<Scope, FabroError> {
        let project_id = requested.ok_or(FabroError::ScopeRequired)?;
        if !self.is_superadmin && !self.project_ids.contains(&project_id) {
            return Err(FabroError::ProjectNotFound);
        }
        Ok(Scope { org_id: self.org_id, project_id })
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub limit: u32,
    pub offset: u32,
}

impl Default for Page {
    fn default() -> Self {
        Self { limit: DEFAULT_PAGE_LIMIT, offset: 0 }
    }
}

impl Page {
    pub fn new(limit: Option<i64>, offset: Option<i64>) -> Self {
        Self {
            limit: limit.unwrap_or(DEFAULT_PAGE_LIMIT as i64).clamp(1, MAX_PAGE_LIMIT as i64) as u32,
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
    query.split('&').map(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        (percent_decode(key), percent_decode(value))
    }).collect()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => { output.push(b' '); index += 1; }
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
            byte => { output.push(byte); index += 1; }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

#[derive(Debug)]
pub enum FabroError {
    ScopeRequired,
    ProjectNotFound,
    QueryNotFound,
    RunNotFound,
    InvalidPage(&'static str),
    InvalidSql(String),
    QueryRejected(String),
    QueryFailed(String),
    BodyTooLarge,
    Timeout,
    Principal(String),
    Project(String),
    Database(sqlx::Error),
    Internal(String),
}

impl fmt::Display for FabroError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ScopeRequired => write!(f, "X-Scarlett-Project is required"),
            Self::ProjectNotFound => write!(f, "Project not found"),
            Self::QueryNotFound => write!(f, "Saved query not found."),
            Self::RunNotFound => write!(f, "Run not found."),
            Self::InvalidPage(message) => f.write_str(message),
            Self::InvalidSql(message) | Self::QueryRejected(message) | Self::QueryFailed(message)
            | Self::Principal(message) | Self::Project(message) | Self::Internal(message) => f.write_str(message),
            Self::BodyTooLarge => write!(f, "Request body exceeds the 4.5 MiB limit"),
            Self::Timeout => write!(f, "Query exceeded the execution time limit"),
            Self::Database(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for FabroError {}

impl From<sqlx::Error> for FabroError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

pub trait PrincipalProvider: Send + Sync + 'static {
    fn principal(&self, headers: &HeaderMap) -> BoxFuture<Result<Principal, FabroError>>;
}

pub trait ProjectProvider: Send + Sync + 'static {
    fn require_project(&self, scope: Scope) -> BoxFuture<Result<(), FabroError>>;
}

pub trait RunUsageProvider: Send + Sync + 'static {
    fn run_usage(&self, scope: Scope, run_id: Uuid) -> BoxFuture<Result<Option<Value>, FabroError>>;
    fn aggregate_usage(&self, scope: Scope) -> BoxFuture<Result<Value, FabroError>>;
}

pub trait InsightsStore: Send + Sync + 'static {
    fn list_queries(&self, scope: Scope, page: Page) -> BoxFuture<Result<PageData<SavedQuery>, FabroError>>;
    fn get_query(&self, scope: Scope, id: &str) -> BoxFuture<Result<Option<SavedQuery>, FabroError>>;
    fn save_query(&self, scope: Scope, input: SaveQueryInput) -> BoxFuture<Result<SavedQuery, FabroError>>;
    fn update_query(&self, scope: Scope, id: &str, input: SaveQueryInput) -> BoxFuture<Result<Option<SavedQuery>, FabroError>>;
    fn delete_query(&self, scope: Scope, id: &str) -> BoxFuture<Result<bool, FabroError>>;
    fn list_history(&self, scope: Scope, page: Page) -> BoxFuture<Result<PageData<QueryHistory>, FabroError>>;
    fn execute(&self, scope: Scope, sql: &str) -> BoxFuture<Result<QueryResult, FabroError>>;
    fn record_history(&self, scope: Scope, sql: &str, result: &QueryResult) -> BoxFuture<Result<(), FabroError>>;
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
    pub principals: Arc<dyn PrincipalProvider>,
    pub projects: Arc<dyn ProjectProvider>,
    pub runs: Arc<dyn RunUsageProvider>,
    pub store: Arc<dyn InsightsStore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation {
    pub operation_id: &'static str,
    pub method: &'static str,
    pub path: &'static str,
}

pub const OPERATIONS: &[Operation] = &[
    Operation { operation_id: "retrieveRunUsage", method: "GET", path: "/api/v1/runs/{id}/usage" },
    Operation { operation_id: "listSavedQueries", method: "GET", path: "/api/v1/insights/queries" },
    Operation { operation_id: "createSavedQuery", method: "POST", path: "/api/v1/insights/queries" },
    Operation { operation_id: "retrieveSavedQuery", method: "GET", path: "/api/v1/insights/queries/{id}" },
    Operation { operation_id: "updateSavedQuery", method: "PUT", path: "/api/v1/insights/queries/{id}" },
    Operation { operation_id: "deleteSavedQuery", method: "DELETE", path: "/api/v1/insights/queries/{id}" },
    Operation { operation_id: "executeQuery", method: "POST", path: "/api/v1/insights/execute" },
    Operation { operation_id: "listQueryHistory", method: "GET", path: "/api/v1/insights/history" },
    Operation { operation_id: "getAggregateUsage", method: "GET", path: "/api/v1/usage" },
];

pub const ROUTES: &[Operation] = OPERATIONS;

pub fn routes(state: InsightsState) -> Router {
    Router::new()
        .route("/api/v1/runs/{id}/usage", get(run_usage))
        .route("/api/v1/insights/queries", get(list_queries).post(create_query))
        .route("/api/v1/insights/queries/{id}", get(get_query).put(update_query).delete(delete_query))
        .route("/api/v1/insights/execute", post(execute_query))
        .route("/api/v1/insights/history", get(list_history))
        .route("/api/v1/usage", get(usage))
        .with_state(state)
}

pub fn register_routes(router: Router, state: InsightsState) -> Router {
    router.merge(routes(state))
}

async fn authenticate(state: &InsightsState, headers: &HeaderMap) -> Result<Scope, FabroError> {
    let principal = state.principals.principal(headers).await?;
    let requested = project_header(headers)?;
    let scope = principal.resolve_scope(requested)?;
    state.projects.require_project(scope).await?;
    Ok(scope)
}

fn project_header(headers: &HeaderMap) -> Result<Option<Uuid>, FabroError> {
    let mut values = headers.get_all("x-scarlett-project").iter();
    let Some(value) = values.next() else { return Ok(None) };
    if values.next().is_some() {
        return Err(FabroError::InvalidSql("X-Scarlett-Project must be supplied exactly once".into()));
    }
    let value = value.to_str().map_err(|_| FabroError::ProjectNotFound)?;
    Uuid::parse_str(value).map(Some).map_err(|_| FabroError::ProjectNotFound)
}

fn json_response<T: Serialize>(status: StatusCode, value: &T) -> Response {
    let mut body = String::new();
    scarlett_core::contracts::js_json::write_js_value(&serde_json::to_value(value).expect("serializable response"), &mut body);
    Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").body(Body::from(body)).expect("valid response")
}

impl IntoResponse for FabroError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::ScopeRequired => (StatusCode::BAD_REQUEST, "project_required"),
            Self::ProjectNotFound => (StatusCode::NOT_FOUND, "project_not_found"),
            Self::QueryNotFound | Self::RunNotFound => (StatusCode::NOT_FOUND, "not_found"),
            Self::InvalidPage(_) | Self::InvalidSql(_) | Self::QueryRejected(_) | Self::QueryFailed(_) => (StatusCode::BAD_REQUEST, "bad_request"),
            Self::BodyTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            Self::Timeout => (StatusCode::BAD_REQUEST, "query_timeout"),
            Self::Principal(_) | Self::Project(_) | Self::Database(_) | Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal_error"),
        };
        let detail = match &self {
            Self::Database(_) | Self::Internal(_) => "The request could not be completed".to_string(),
            _ => self.to_string(),
        };
        let request_id = Uuid::new_v4().to_string();
        let body = json!({"errors": [{"status": status.as_u16().to_string(), "title": status.canonical_reason().unwrap_or("Unknown"), "detail": detail, "code": code}], "request_id": request_id});
        let mut response = json_response(status, &body);
        response.headers_mut().insert("x-request-id", HeaderValue::from_str(&request_id).expect("uuid header"));
        response
    }
}

async fn decode_body<T: for<'de> Deserialize<'de>>(request: Request<Body>) -> Result<T, FabroError> {
    let bytes = to_bytes(request.into_body(), MAX_BODY_BYTES.saturating_mul(2)).await.map_err(|_| FabroError::InvalidSql("Invalid request body.".into()))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(FabroError::BodyTooLarge);
    }
    serde_json::from_slice(&bytes).map_err(|_| FabroError::InvalidSql("Invalid request body.".into()))
}

fn split_request(request: Request<Body>) -> (HeaderMap, axum::http::Uri, Request<Body>) {
    let (parts, body) = request.into_parts();
    let remaining = Request::from_parts(parts.clone(), body);
    (parts.headers, parts.uri, remaining)
}

async fn list_queries(State(state): State<InsightsState>, request: Request<Body>) -> Result<Response, FabroError> {
    let (headers, uri, _) = split_request(request);
    let scope = authenticate(&state, &headers).await?;
    let result = state.store.list_queries(scope, Page::from_uri(&uri)).await?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn create_query(State(state): State<InsightsState>, request: Request<Body>) -> Result<Response, FabroError> {
    let (headers, _, request) = split_request(request);
    let scope = authenticate(&state, &headers).await?;
    let input: SaveQueryInput = decode_body(request).await?;
    validate_saved_query(&input)?;
    let result = state.store.save_query(scope, input).await?;
    Ok(json_response(StatusCode::CREATED, &result))
}

async fn get_query(State(state): State<InsightsState>, Path(id): Path<String>, headers: HeaderMap) -> Result<Response, FabroError> {
    let scope = authenticate(&state, &headers).await?;
    let result = state.store.get_query(scope, &id).await?.ok_or(FabroError::QueryNotFound)?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn update_query(State(state): State<InsightsState>, Path(id): Path<String>, request: Request<Body>) -> Result<Response, FabroError> {
    let (headers, _, request) = split_request(request);
    let scope = authenticate(&state, &headers).await?;
    let input: SaveQueryInput = decode_body(request).await?;
    validate_saved_query(&input)?;
    let result = state.store.update_query(scope, &id, input).await?.ok_or(FabroError::QueryNotFound)?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn delete_query(State(state): State<InsightsState>, Path(id): Path<String>, headers: HeaderMap) -> Result<Response, FabroError> {
    let scope = authenticate(&state, &headers).await?;
    if !state.store.delete_query(scope, &id).await? {
        return Err(FabroError::QueryNotFound);
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn execute_query(State(state): State<InsightsState>, request: Request<Body>) -> Result<Response, FabroError> {
    let (headers, _, request) = split_request(request);
    let scope = authenticate(&state, &headers).await?;
    let input: ExecuteInput = decode_body(request).await?;
    validate_sql(&input.sql)?;
    let result = state.store.execute(scope, &input.sql).await?;
    state.store.record_history(scope, &input.sql, &result).await?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn list_history(State(state): State<InsightsState>, request: Request<Body>) -> Result<Response, FabroError> {
    let (headers, uri, _) = split_request(request);
    let scope = authenticate(&state, &headers).await?;
    let result = state.store.list_history(scope, Page::from_uri(&uri)).await?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn run_usage(State(state): State<InsightsState>, Path(id): Path<String>, headers: HeaderMap) -> Result<Response, FabroError> {
    let scope = authenticate(&state, &headers).await?;
    let id = Uuid::parse_str(&id).map_err(|_| FabroError::InvalidSql("Invalid run id.".into()))?;
    let result = state.runs.run_usage(scope, id).await?.ok_or(FabroError::RunNotFound)?;
    Ok(json_response(StatusCode::OK, &result))
}

async fn usage(State(state): State<InsightsState>, headers: HeaderMap) -> Result<Response, FabroError> {
    let scope = authenticate(&state, &headers).await?;
    let result = state.runs.aggregate_usage(scope).await?;
    Ok(json_response(StatusCode::OK, &result))
}

fn validate_saved_query(input: &SaveQueryInput) -> Result<(), FabroError> {
    if input.name.trim().is_empty() {
        return Err(FabroError::InvalidSql("name must not be empty".into()));
    }
    validate_sql(&input.sql)
}

fn validate_sql(sql: &str) -> Result<(), FabroError> {
    if sql.trim().is_empty() {
        return Err(FabroError::InvalidSql("sql must not be empty".into()));
    }
    if sql.len() > MAX_SQL_BYTES {
        return Err(FabroError::InvalidSql("sql exceeds the 32768 byte limit".into()));
    }
    if sql.as_bytes().contains(&0) {
        return Err(FabroError::InvalidSql("sql must not contain NUL bytes".into()));
    }
    Ok(())
}

fn timestamp(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Micros, true)
}

#[derive(Clone)]
pub struct PostgresInsightsStore {
    pool: PgPool,
    statement_timeout: Duration,
    max_rows: usize,
}

impl PostgresInsightsStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool, statement_timeout: Duration::from_secs(10), max_rows: MAX_ROWS }
    }

    pub fn with_limits(mut self, timeout: Duration, max_rows: usize) -> Self {
        self.statement_timeout = timeout;
        self.max_rows = max_rows.clamp(1, MAX_ROWS);
        self
    }
}

impl InsightsStore for PostgresInsightsStore {
    fn list_queries(&self, scope: Scope, page: Page) -> BoxFuture<Result<PageData<SavedQuery>, FabroError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let rows = sqlx::query("SELECT id, name, sql, created_at, updated_at FROM scarlett_api_saved_queries WHERE org = $1 AND project = $2 ORDER BY created_at, id LIMIT $3 OFFSET $4")
                .bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .bind(i64::from(page.limit) + 1).bind(i64::from(page.offset))
                .fetch_all(&pool).await?;
            Ok(page_data(rows, page.limit as usize, saved_query)?)
        })
    }

    fn get_query(&self, scope: Scope, id: &str) -> BoxFuture<Result<Option<SavedQuery>, FabroError>> {
        let pool = self.pool.clone();
        let id = id.to_owned();
        Box::pin(async move {
            let row = sqlx::query("SELECT id, name, sql, created_at, updated_at FROM scarlett_api_saved_queries WHERE id = $1 AND org = $2 AND project = $3")
                .bind(id).bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .fetch_optional(&pool).await?;
            row.as_ref().map(saved_query).transpose()
        })
    }

    fn save_query(&self, scope: Scope, input: SaveQueryInput) -> BoxFuture<Result<SavedQuery, FabroError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let row = sqlx::query("INSERT INTO scarlett_api_saved_queries (id, org, project, name, sql) VALUES ($1, $2, $3, $4, $5) RETURNING id, name, sql, created_at, updated_at")
                .bind(Uuid::new_v4().to_string()).bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .bind(input.name).bind(input.sql).fetch_one(&pool).await?;
            saved_query(&row)
        })
    }

    fn update_query(&self, scope: Scope, id: &str, input: SaveQueryInput) -> BoxFuture<Result<Option<SavedQuery>, FabroError>> {
        let pool = self.pool.clone();
        let id = id.to_owned();
        Box::pin(async move {
            let row = sqlx::query("UPDATE scarlett_api_saved_queries SET name = $4, sql = $5, updated_at = now() WHERE id = $1 AND org = $2 AND project = $3 RETURNING id, name, sql, created_at, updated_at")
                .bind(id).bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .bind(input.name).bind(input.sql).fetch_optional(&pool).await?;
            row.as_ref().map(saved_query).transpose()
        })
    }

    fn delete_query(&self, scope: Scope, id: &str) -> BoxFuture<Result<bool, FabroError>> {
        let pool = self.pool.clone();
        let id = id.to_owned();
        Box::pin(async move {
            let result = sqlx::query("DELETE FROM scarlett_api_saved_queries WHERE id = $1 AND org = $2 AND project = $3")
                .bind(id).bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .execute(&pool).await?;
            Ok(result.rows_affected() != 0)
        })
    }

    fn list_history(&self, scope: Scope, page: Page) -> BoxFuture<Result<PageData<QueryHistory>, FabroError>> {
        let pool = self.pool.clone();
        Box::pin(async move {
            let rows = sqlx::query("SELECT id, sql, timestamp, elapsed, row_count FROM scarlett_api_query_history WHERE org = $1 AND project = $2 ORDER BY timestamp DESC, id DESC LIMIT $3 OFFSET $4")
                .bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .bind(i64::from(page.limit) + 1).bind(i64::from(page.offset))
                .fetch_all(&pool).await?;
            Ok(page_data(rows, page.limit as usize, history)?)
        })
    }

    fn execute(&self, scope: Scope, sql: &str) -> BoxFuture<Result<QueryResult, FabroError>> {
        let pool = self.pool.clone();
        let sql = sql.to_owned();
        let timeout = self.statement_timeout;
        let max_rows = self.max_rows;
        Box::pin(async move { execute_readonly(&pool, scope, &sql, timeout, max_rows).await })
    }

    fn record_history(&self, scope: Scope, sql: &str, result: &QueryResult) -> BoxFuture<Result<(), FabroError>> {
        let pool = self.pool.clone();
        let sql = sql.to_owned();
        let result = result.clone();
        Box::pin(async move {
            sqlx::query("INSERT INTO scarlett_api_query_history (id, org, project, sql, elapsed, row_count) VALUES ($1, $2, $3, $4, $5, $6)")
                .bind(Uuid::new_v4().to_string()).bind(scope.org_id.to_string()).bind(scope.project_id.to_string())
                .bind(sql).bind(result.elapsed).bind(result.row_count as i64)
                .execute(&pool).await?;
            Ok(())
        })
    }
}

fn page_data<T>(rows: Vec<PgRow>, limit: usize, decode: fn(&PgRow) -> Result<T, FabroError>) -> Result<PageData<T>, FabroError> {
    let has_more = rows.len() > limit;
    let data = rows.iter().take(limit).map(decode).collect::<Result<Vec<_>, _>>()?;
    Ok(PageData { data, meta: PageMeta { has_more } })
}

fn saved_query(row: &PgRow) -> Result<SavedQuery, FabroError> {
    Ok(SavedQuery {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        sql: row.try_get("sql")?,
        created_at: timestamp(row.try_get::<DateTime<Utc>, _>("created_at")?),
        updated_at: timestamp(row.try_get::<DateTime<Utc>, _>("updated_at")?),
    })
}

fn history(row: &PgRow) -> Result<QueryHistory, FabroError> {
    Ok(QueryHistory {
        id: row.try_get("id")?,
        sql: row.try_get("sql")?,
        timestamp: timestamp(row.try_get::<DateTime<Utc>, _>("timestamp")?),
        elapsed: row.try_get::<f64, _>("elapsed")?,
        row_count: row.try_get::<i64, _>("row_count")?.max(0) as u64,
    })
}

async fn execute_readonly(pool: &PgPool, scope: Scope, sql: &str, timeout: Duration, max_rows: usize) -> Result<QueryResult, FabroError> {
    let started = Instant::now();
    let mut connection = pool.acquire().await?;
    let mut transaction = connection.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY").execute(&mut *transaction).await?;
    sqlx::query("SET LOCAL ROLE scarlett_insights_reader").execute(&mut *transaction).await?;
    sqlx::query("SELECT set_config('row_security', 'on', true), set_config('scarlett.org_id', $1, true), set_config('scarlett.project_id', $2, true), set_config('statement_timeout', $3, true)")
        .bind(scope.org_id.to_string()).bind(scope.project_id.to_string()).bind(timeout.as_millis().to_string())
        .execute(&mut *transaction).await?;
    let explain = format!("EXPLAIN (FORMAT JSON) {sql}");
    let plan = sqlx::query(&explain).fetch_one(&mut *transaction).await.map_err(query_error)?;
    let plan: Value = plan.try_get(0)?;
    validate_plan(&mut transaction, &plan).await?;
    let describe = transaction.describe(sql).await.map_err(query_error)?;
    let columns = describe.columns().iter().map(|column| column.name().to_owned()).collect::<Vec<_>>();
    let types = describe.columns().iter().map(|column| column.type_info().name().to_owned()).collect::<Vec<_>>();
    let mut stream = sqlx::raw_sql(sql).fetch(&mut *transaction);
    let mut rows = Vec::new();
    while let Some(row) = stream.next().await {
        if rows.len() == max_rows {
            break;
        }
        let row = row.map_err(query_error)?;
        rows.push(decode_row(&row, &types)?);
    }
    drop(stream);
    transaction.rollback().await?;
    let row_count = rows.len() as u64;
    Ok(QueryResult { columns, rows, elapsed: started.elapsed().as_secs_f64(), row_count })
}

fn query_error(error: sqlx::Error) -> FabroError {
    match &error {
        sqlx::Error::Database(database) if database.code().as_deref() == Some("57014") => FabroError::Timeout,
        _ => FabroError::QueryFailed("Bad SQL or query error".into()),
    }
}

async fn validate_plan(connection: &mut PgConnection, plan: &Value) -> Result<(), FabroError> {
    let mut relations = Vec::new();
    collect_relations(plan, &mut relations);
    for (schema, relation) in relations {
        let row = sqlx::query("SELECT c.relkind, c.relrowsecurity, c.relforcerowsecurity, n.nspname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relname = $1 AND n.nspname = COALESCE($2, current_schema())")
            .bind(&relation).bind(&schema).fetch_optional(&mut *connection).await?;
        let Some(row) = row else {
            return Err(FabroError::QueryRejected("Query relation could not be verified".into()));
        };
        let kind = row.try_get::<i8, _>("relkind")? as u8;
        let name: String = row.try_get("nspname")?;
        if name != "public" || !matches!(kind, b'r' | b'p') {
            return Err(FabroError::QueryRejected("Query relation is not allowed".into()));
        }
        if !row.try_get::<bool, _>("relrowsecurity")? || !row.try_get::<bool, _>("relforcerowsecurity")? {
            return Err(FabroError::QueryRejected("Query relation must enforce row-level security".into()));
        }
        let policy = sqlx::query("SELECT count(*) FROM pg_policy pol JOIN pg_class c ON c.oid = pol.polrelid JOIN pg_namespace n ON n.oid = c.relnamespace WHERE c.relname = $1 AND n.nspname = $2 AND pg_get_expr(pol.polqual, pol.polrelid) LIKE '%scarlett.project_id%'")
            .bind(&relation).bind(&name).fetch_one(&mut *connection).await?;
        if policy.try_get::<i64, _>(0)? == 0 {
            return Err(FabroError::QueryRejected("Query relation lacks project row-level security".into()));
        }
    }
    Ok(())
}

fn collect_relations(value: &Value, relations: &mut Vec<(Option<String>, String)>) {
    match value {
        Value::Object(object) => {
            if object.contains_key("Function Name") {
                relations.push((Some(String::new()), String::new()));
            }
            if let Some(Value::String(relation)) = object.get("Relation Name") {
                let schema = object.get("Schema").and_then(Value::as_str).map(str::to_owned);
                relations.push((schema, relation.clone()));
            }
            for child in object.values() {
                collect_relations(child, relations);
            }
        }
        Value::Array(array) => {
            for child in array {
                collect_relations(child, relations);
            }
        }
        _ => {}
    }
}

fn decode_row(row: &PgRow, types: &[String]) -> Result<Vec<Value>, FabroError> {
    (0..row.columns().len()).map(|index| {
        let raw = row.try_get_raw(index)?;
        if raw.is_null() {
            return Ok(Value::Null);
        }
        let value = match types[index].to_ascii_uppercase().as_str() {
            "BOOL" => Value::Bool(row.try_get::<bool, _>(index)?),
            "INT2" => json!(row.try_get::<i16, _>(index)?),
            "INT4" => json!(row.try_get::<i32, _>(index)?),
            "INT8" => json!(row.try_get::<i64, _>(index)?),
            "FLOAT4" => number(row.try_get::<f32, _>(index)? as f64)?,
            "FLOAT8" => number(row.try_get::<f64, _>(index)?)?,
            "JSON" | "JSONB" => row.try_get::<Value, _>(index)?,
            "UUID" => Value::String(decode_uuid(raw)?),
            "TIMESTAMP" => Value::String(row.try_get::<chrono::NaiveDateTime, _>(index)?.and_utc().to_rfc3339_opts(SecondsFormat::Micros, true)),
            "TIMESTAMPTZ" => Value::String(timestamp(row.try_get::<DateTime<Utc>, _>(index)?)),
            "DATE" => Value::String(row.try_get::<chrono::NaiveDate, _>(index)?.to_string()),
            "NUMERIC" => Value::String(decode_numeric(raw)?),
            "TEXT" | "VARCHAR" | "CHAR" | "BPCHAR" | "NAME" | "UNKNOWN" => Value::String(row.try_get::<String, _>(index)?),
            other => return Err(FabroError::QueryFailed(format!("Unsupported result type: {other}"))),
        };
        Ok(value)
    }).collect()
}

fn number(value: f64) -> Result<Value, FabroError> {
    serde_json::Number::from_f64(value).map(Value::Number).ok_or_else(|| FabroError::QueryFailed("Non-finite numbers are not supported".into()))
}

fn decode_uuid(raw: sqlx::postgres::PgValueRef<'_>) -> Result<String, FabroError> {
    let bytes = raw.as_bytes().map_err(|_| FabroError::QueryFailed("Invalid UUID result".into()))?;
    if bytes.len() == 16 {
        let hex = bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        return Ok(format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| FabroError::QueryFailed("Invalid UUID result".into()))?;
    Uuid::parse_str(text).map(|id| id.to_string()).map_err(|_| FabroError::QueryFailed("Invalid UUID result".into()))
}

fn decode_numeric(raw: sqlx::postgres::PgValueRef<'_>) -> Result<String, FabroError> {
    let bytes = raw.as_bytes().map_err(|_| FabroError::QueryFailed("Invalid numeric result".into()))?;
    if bytes.len() < 8 {
        return Err(FabroError::QueryFailed("Invalid numeric result".into()));
    }
    let count = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
    let weight = i16::from_be_bytes([bytes[2], bytes[3]]) as i32;
    let sign = u16::from_be_bytes([bytes[4], bytes[5]]);
    let scale = u16::from_be_bytes([bytes[6], bytes[7]]) as usize;
    if sign == 0xc000 {
        return Err(FabroError::QueryFailed("Non-finite numbers are not supported".into()));
    }
    if bytes.len() != 8 + count * 2 || !matches!(sign, 0 | 0x4000) {
        return Err(FabroError::QueryFailed("Invalid numeric result".into()));
    }
    let mut digits = Vec::with_capacity(count);
    for index in 0..count {
        let offset = 8 + index * 2;
        let digit = i16::from_be_bytes([bytes[offset], bytes[offset + 1]]);
        if !(0..10_000).contains(&digit) {
            return Err(FabroError::QueryFailed("Invalid numeric result".into()));
        }
        digits.push(digit as u32);
    }
    let mut output = String::new();
    if sign == 0x4000 && digits.iter().any(|digit| *digit != 0) {
        output.push('-');
    }
    let integer_groups = weight + 1;
    if integer_groups <= 0 {
        output.push('0');
    } else {
        for index in 0..integer_groups as usize {
            let digit = digits.get(index).copied().unwrap_or(0);
            if index == 0 {
                output.push_str(&digit.to_string());
            } else {
                output.push_str(&format!("{digit:04}"));
            }
        }
    }
    if scale > 0 {
        output.push('.');
        let fractional_groups = scale.div_ceil(4);
        for group in 0..fractional_groups {
            let index = integer_groups.max(0) as usize + group;
            let digit = digits.get(index).copied().unwrap_or(0);
            output.push_str(&format!("{digit:04}"));
        }
        output.truncate(output.len() - (fractional_groups * 4 - scale));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderMap, HeaderValue, Request};
    use std::sync::Mutex;

    fn principal(projects: &[Uuid], default: Option<Uuid>) -> Principal {
        Principal {
            user_id: Uuid::new_v4(),
            org_id: Uuid::new_v4(),
            project_ids: projects.iter().copied().collect(),
            default_project_id: default,
            is_superadmin: false,
        }
    }

    struct FixedPrincipal(Principal);

    impl PrincipalProvider for FixedPrincipal {
        fn principal(&self, _: &HeaderMap) -> BoxFuture<Result<Principal, FabroError>> {
            let principal = self.0.clone();
            Box::pin(async move { Ok(principal) })
        }
    }

    struct AllowProject;

    impl ProjectProvider for AllowProject {
        fn require_project(&self, _: Scope) -> BoxFuture<Result<(), FabroError>> {
            Box::pin(async { Ok(()) })
        }
    }

    struct FixedRuns {
        run: Option<Value>,
        aggregate: Value,
    }

    impl RunUsageProvider for FixedRuns {
        fn run_usage(&self, _: Scope, _: Uuid) -> BoxFuture<Result<Option<Value>, FabroError>> {
            let run = self.run.clone();
            Box::pin(async move { Ok(run) })
        }

        fn aggregate_usage(&self, _: Scope) -> BoxFuture<Result<Value, FabroError>> {
            let value = self.aggregate.clone();
            Box::pin(async move { Ok(value) })
        }
    }

    #[derive(Default)]
    struct MemoryStore {
        queries: Mutex<Vec<SavedQuery>>,
        history: Mutex<Vec<QueryHistory>>,
        last_page: Mutex<Option<Page>>,
    }

    impl MemoryStore {
        fn seeded() -> Self {
            let store = Self::default();
            for index in 0..3 {
                store.queries.lock().unwrap().push(SavedQuery {
                    id: format!("q{index}"),
                    name: format!("Query {index}"),
                    sql: "SELECT 1".into(),
                    created_at: timestamp(Utc::now()),
                    updated_at: timestamp(Utc::now()),
                });
            }
            store
        }
    }

    impl InsightsStore for MemoryStore {
        fn list_queries(&self, _: Scope, page: Page) -> BoxFuture<Result<PageData<SavedQuery>, FabroError>> {
            *self.last_page.lock().unwrap() = Some(page);
            let rows = self.queries.lock().unwrap().clone();
            Box::pin(async move {
                let offset = page.offset as usize;
                let limit = page.limit as usize;
                let data = rows.iter().skip(offset).take(limit).cloned().collect::<Vec<_>>();
                let has_more = rows.len() > offset + data.len();
                Ok(PageData { data, meta: PageMeta { has_more } })
            })
        }

        fn get_query(&self, _: Scope, id: &str) -> BoxFuture<Result<Option<SavedQuery>, FabroError>> {
            let found = self.queries.lock().unwrap().iter().find(|query| query.id == id).cloned();
            Box::pin(async move { Ok(found) })
        }

        fn save_query(&self, _: Scope, input: SaveQueryInput) -> BoxFuture<Result<SavedQuery, FabroError>> {
            let query = SavedQuery {
                id: Uuid::new_v4().to_string(),
                name: input.name,
                sql: input.sql,
                created_at: timestamp(Utc::now()),
                updated_at: timestamp(Utc::now()),
            };
            self.queries.lock().unwrap().push(query.clone());
            Box::pin(async move { Ok(query) })
        }

        fn update_query(&self, _: Scope, id: &str, input: SaveQueryInput) -> BoxFuture<Result<Option<SavedQuery>, FabroError>> {
            let mut queries = self.queries.lock().unwrap();
            let Some(query) = queries.iter_mut().find(|query| query.id == id) else {
                return Box::pin(async { Ok(None) });
            };
            query.name = input.name;
            query.sql = input.sql;
            query.updated_at = timestamp(Utc::now());
            let updated = query.clone();
            Box::pin(async move { Ok(Some(updated)) })
        }

        fn delete_query(&self, _: Scope, id: &str) -> BoxFuture<Result<bool, FabroError>> {
            let mut queries = self.queries.lock().unwrap();
            let before = queries.len();
            queries.retain(|query| query.id != id);
            let deleted = queries.len() != before;
            Box::pin(async move { Ok(deleted) })
        }

        fn list_history(&self, _: Scope, page: Page) -> BoxFuture<Result<PageData<QueryHistory>, FabroError>> {
            let rows = self.history.lock().unwrap().clone();
            Box::pin(async move {
                let offset = page.offset as usize;
                let limit = page.limit as usize;
                let data = rows.iter().skip(offset).take(limit).cloned().collect::<Vec<_>>();
                let has_more = rows.len() > offset + data.len();
                Ok(PageData { data, meta: PageMeta { has_more } })
            })
        }

        fn execute(&self, _: Scope, _: &str) -> BoxFuture<Result<QueryResult, FabroError>> {
            Box::pin(async {
                Ok(QueryResult { columns: vec!["n".into()], rows: vec![vec![json!(1)]], elapsed: 0.01, row_count: 1 })
            })
        }

        fn record_history(&self, _: Scope, sql: &str, result: &QueryResult) -> BoxFuture<Result<(), FabroError>> {
            let entry = QueryHistory {
                id: Uuid::new_v4().to_string(),
                sql: sql.to_owned(),
                timestamp: timestamp(Utc::now()),
                elapsed: result.elapsed,
                row_count: result.row_count,
            };
            self.history.lock().unwrap().insert(0, entry);
            Box::pin(async { Ok(()) })
        }
    }

    fn state(store: Arc<MemoryStore>, principal: Principal) -> InsightsState {
        InsightsState {
            principals: Arc::new(FixedPrincipal(principal)),
            projects: Arc::new(AllowProject),
            runs: Arc::new(FixedRuns {
                run: Some(json!({"stages": [], "totals": {}, "by_model": []})),
                aggregate: json!({"totals": {"runs": 2}, "by_model": []}),
            }),
            store,
        }
    }

    fn request(method: &str, uri: &str, body: Option<Value>, project: Option<Uuid>) -> Request<Body> {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(project) = project {
            builder = builder.header("x-scarlett-project", project.to_string());
        }
        builder.body(body.map_or_else(Body::empty, |value| Body::from(value.to_string()))).unwrap()
    }

    async fn body(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), MAX_BODY_BYTES).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn saved_query_crud_and_missing_id() {
        let project = Uuid::new_v4();
        let store = Arc::new(MemoryStore::default());
        let state = state(store, principal(&[project], None));
        let created = create_query(State(state.clone()), request("POST", "/api/v1/insights/queries", Some(json!({"name": "N", "sql": "SELECT 1"})), Some(project))).await.unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let created = body(created).await;
        let id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["name"], "N");
        let fetched = get_query(State(state.clone()), Path(id.clone()), {
            let mut headers = HeaderMap::new();
            headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
            headers
        }).await.unwrap();
        assert_eq!(fetched.status(), StatusCode::OK);
        let updated = update_query(State(state.clone()), Path(id.clone()), request("PUT", "/", Some(json!({"name": "Updated", "sql": "SELECT 2"})), Some(project))).await.unwrap();
        let updated = body(updated).await;
        assert_eq!(updated["name"], "Updated");
        assert_eq!(updated["created_at"], created["created_at"]);
        let headers = || {
            let mut headers = HeaderMap::new();
            headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
            headers
        };
        let deleted = delete_query(State(state.clone()), Path(id.clone()), headers()).await.unwrap();
        assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
        let missing = delete_query(State(state.clone()), Path(id.clone()), headers()).await.unwrap_err().into_response();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let payload = body(missing).await;
        assert_eq!(payload["errors"][0]["detail"], "Saved query not found.");
        assert!(missing_request_id(&payload));
    }

    #[tokio::test]
    async fn oversized_body_answers_413() {
        let project = Uuid::new_v4();
        let store = Arc::new(MemoryStore::default());
        let state = state(store, principal(&[project], None));
        let oversized = "x".repeat(MAX_BODY_BYTES + 1);
        let response = create_query(State(state), request("POST", "/api/v1/insights/queries", Some(json!({"name": "N", "sql": oversized})), Some(project))).await.unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(body(response).await["errors"][0]["code"], "payload_too_large");
    }

    fn missing_request_id(payload: &Value) -> bool {
        payload["request_id"].as_str().is_some_and(|id| Uuid::parse_str(id).is_ok())
    }

    #[tokio::test]
    async fn pagination_is_read_from_query_string_and_clamped() {
        let project = Uuid::new_v4();
        let store = Arc::new(MemoryStore::seeded());
        let state = state(store.clone(), principal(&[project], None));
        let response = list_queries(State(state.clone()), request("GET", "/api/v1/insights/queries?page[limit]=1&page[offset]=0", None, Some(project))).await.unwrap();
        let payload = body(response).await;
        assert_eq!(payload["data"].as_array().unwrap().len(), 1);
        assert_eq!(payload["meta"]["has_more"], true);
        assert_eq!(store.last_page.lock().unwrap().unwrap().limit, 1);
        list_queries(State(state.clone()), request("GET", "/api/v1/insights/queries?page[limit]=200&page[offset]=99999999", None, Some(project))).await.unwrap();
        let page = store.last_page.lock().unwrap().unwrap();
        assert_eq!((page.limit, page.offset), (100, 1_000_000));
        list_queries(State(state), request("GET", "/api/v1/insights/queries?page[limit]=0", None, Some(project))).await.unwrap();
        assert_eq!(store.last_page.lock().unwrap().unwrap().limit, 1);
    }

    #[tokio::test]
    async fn project_scope_rules_and_errors() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let store = Arc::new(MemoryStore::default());
        let ambiguous = state(store.clone(), principal(&[first, second], None));
        let error = list_queries(State(ambiguous), request("GET", "/api/v1/insights/queries", None, None)).await.unwrap_err().into_response();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        let payload = body(error).await;
        assert_eq!(payload["errors"][0]["code"], "project_required");
        let single = state(store.clone(), principal(&[first], None));
        let error = list_queries(State(single), request("GET", "/api/v1/insights/queries", None, None)).await.unwrap_err().into_response();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(body(error).await["errors"][0]["code"], "project_required");
        let foreign = state(store.clone(), principal(&[first], None));
        let error = list_queries(State(foreign), request("GET", "/api/v1/insights/queries", None, Some(second))).await.unwrap_err().into_response();
        assert_eq!(error.status(), StatusCode::NOT_FOUND);
        assert_eq!(body(error).await["errors"][0]["code"], "project_not_found");
        let malformed = state(store, principal(&[first], None));
        let mut request = request("GET", "/api/v1/insights/queries", None, None);
        request.headers_mut().insert("x-scarlett-project", HeaderValue::from_static("not-a-uuid"));
        let error = list_queries(State(malformed), request).await.unwrap_err().into_response();
        assert_eq!(error.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn execute_records_history_newest_first() {
        let project = Uuid::new_v4();
        let store = Arc::new(MemoryStore::default());
        let state = state(store, principal(&[project], None));
        let response = execute_query(State(state.clone()), request("POST", "/api/v1/insights/execute", Some(json!({"sql": "SELECT 1"})), Some(project))).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = body(response).await;
        assert_eq!(payload["columns"], json!(["n"]));
        assert_eq!(payload["rows"], json!([[1]]));
        assert_eq!(payload["row_count"], 1);
        execute_query(State(state.clone()), request("POST", "/api/v1/insights/execute", Some(json!({"sql": "SELECT 2"})), Some(project))).await.unwrap();
        let history = list_history(State(state), request("GET", "/api/v1/insights/history", None, Some(project))).await.unwrap();
        let history = body(history).await;
        assert_eq!(history["data"][0]["sql"], "SELECT 2");
        assert_eq!(history["data"][1]["sql"], "SELECT 1");
        assert_eq!(history["data"][0]["row_count"], 1);
    }

    #[tokio::test]
    async fn usage_endpoints_delegate_and_validate_ids() {
        let project = Uuid::new_v4();
        let store = Arc::new(MemoryStore::default());
        let state = state(store, principal(&[project], None));
        let headers = || {
            let mut headers = HeaderMap::new();
            headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
            headers
        };
        let run = run_usage(State(state.clone()), Path(Uuid::new_v4().to_string()), headers()).await.unwrap();
        assert_eq!(run.status(), StatusCode::OK);
        assert_eq!(body(run).await["by_model"], json!([]));
        let aggregate = usage(State(state.clone()), headers()).await.unwrap();
        assert_eq!(body(aggregate).await["totals"]["runs"], 2);
        let error = run_usage(State(state), Path("not-a-ulid".into()), headers()).await.unwrap_err().into_response();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn error_responses_carry_fabro_shape_and_request_id() {
        let project = Uuid::new_v4();
        let store = Arc::new(MemoryStore::default());
        let state = state(store, principal(&[project], None));
        let mut headers = HeaderMap::new();
        headers.insert("x-scarlett-project", HeaderValue::from_str(&project.to_string()).unwrap());
        let response = get_query(State(state), Path("missing".into()), headers).await.unwrap_err().into_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let header = response.headers().get("x-request-id").unwrap().to_str().unwrap().to_owned();
        let payload = body(response).await;
        assert_eq!(payload["errors"][0]["status"], "404");
        assert_eq!(payload["errors"][0]["title"], "Not Found");
        assert_eq!(payload["errors"][0]["detail"], "Saved query not found.");
        assert_eq!(payload["request_id"].as_str(), Some(header.as_str()));
    }

    async fn db_pool() -> Option<PgPool> {
        static MIGRATED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
        let url = std::env::var("SCARLETT_PG_TEST_URL").ok()?;
        let pool = PgPool::connect(&url).await.expect("lab database");
        MIGRATED.get_or_init(|| async {
            sqlx::raw_sql(include_str!("../../../../../migrations/0190-scarlett-api-insights.sql"))
                .execute(&pool).await.expect("migration");
        }).await;
        Some(pool)
    }

    fn db_scope(tag: u8) -> Scope {
        Scope {
            org_id: Uuid::from_u128(0xfb15_0000_0000_0000_0000_0000_0000_0000 + u128::from(tag)),
            project_id: Uuid::from_u128(0xfb15_0000_0000_0000_0000_0000_0000_0001 + u128::from(tag)),
        }
    }

    #[tokio::test]
    async fn postgres_store_enforces_project_isolation() {
        let Some(pool) = db_pool().await else { return };
        let store = PostgresInsightsStore::new(pool.clone());
        let scope_a = db_scope(1);
        let scope_b = db_scope(2);
        let created = store.save_query(scope_a, SaveQueryInput { name: "A".into(), sql: "SELECT 1".into() }).await.unwrap();
        assert!(store.get_query(scope_b, &created.id).await.unwrap().is_none());
        assert!(store.list_queries(scope_b, Page::default()).await.unwrap().data.is_empty());
        assert!(!store.delete_query(scope_b, &created.id).await.unwrap());
        assert!(store.update_query(scope_b, &created.id, SaveQueryInput { name: "B".into(), sql: "SELECT 2".into() }).await.unwrap().is_none());
        let fetched = store.get_query(scope_a, &created.id).await.unwrap().unwrap();
        assert_eq!(fetched.name, "A");
        assert!(store.delete_query(scope_a, &created.id).await.unwrap());
        assert!(!store.delete_query(scope_a, &created.id).await.unwrap());
    }

    #[tokio::test]
    async fn postgres_execute_refuses_writes_unprotected_relations_and_caps_rows() {
        let Some(pool) = db_pool().await else { return };
        sqlx::query("CREATE TABLE IF NOT EXISTS public.fb15_no_rls (value int)").execute(&pool).await.unwrap();
        sqlx::query("GRANT SELECT ON public.fb15_no_rls TO scarlett_insights_reader").execute(&pool).await.unwrap();
        let store = PostgresInsightsStore::new(pool.clone()).with_limits(Duration::from_secs(10), 2);
        let scope = db_scope(3);
        for index in 0..3 {
            store.save_query(scope, SaveQueryInput { name: format!("Q{index}"), sql: "SELECT 1".into() }).await.unwrap();
        }
        let write = store.execute(scope, "DELETE FROM scarlett_api_saved_queries").await.unwrap_err();
        assert!(matches!(write, FabroError::QueryFailed(_)));
        let unprotected = store.execute(scope, "SELECT value FROM fb15_no_rls").await.unwrap_err();
        assert!(matches!(unprotected, FabroError::QueryRejected(_)));
        let multi = store.execute(scope, "SELECT 1; SELECT 2").await.unwrap_err();
        assert!(matches!(multi, FabroError::QueryFailed(_)));
        let capped = store.execute(scope, "SELECT id FROM scarlett_api_saved_queries").await.unwrap();
        assert_eq!(capped.row_count, 2);
        assert_eq!(capped.rows.len(), 2);
        let other = store.execute(db_scope(4), "SELECT id FROM scarlett_api_saved_queries").await.unwrap();
        assert_eq!(other.row_count, 0);
        store.record_history(scope, "SELECT id FROM scarlett_api_saved_queries", &capped).await.unwrap();
        let history = store.list_history(scope, Page::default()).await.unwrap();
        assert_eq!(history.data[0].row_count, 2);
        assert!(store.list_history(db_scope(4), Page::default()).await.unwrap().data.is_empty());
        sqlx::query("DROP TABLE public.fb15_no_rls").execute(&pool).await.unwrap();
    }

    #[tokio::test]
    async fn postgres_execute_decodes_scalars_and_empty_results() {
        let Some(pool) = db_pool().await else { return };
        let store = PostgresInsightsStore::new(pool);
        let scope = db_scope(5);
        let result = store.execute(scope, "SELECT true AS flag, 42::int8 AS n, 1.5::float8 AS f, 'x'::text AS s, NULL::text AS missing, '550e8400-e29b-41d4-a716-446655440000'::uuid AS id WHERE false").await.unwrap();
        assert_eq!(result.row_count, 0);
        assert_eq!(result.columns, vec!["flag", "n", "f", "s", "missing", "id"]);
        let result = store.execute(scope, "SELECT true AS flag, 42::int8 AS n, 1.5::float8 AS f, 'x'::text AS s, NULL::text AS missing, '550e8400-e29b-41d4-a716-446655440000'::uuid AS id").await.unwrap();
        assert_eq!(result.rows[0][0], json!(true));
        assert_eq!(result.rows[0][1], json!(42));
        assert_eq!(result.rows[0][2], json!(1.5));
        assert_eq!(result.rows[0][3], json!("x"));
        assert_eq!(result.rows[0][4], Value::Null);
        assert_eq!(result.rows[0][5], json!("550e8400-e29b-41d4-a716-446655440000"));
    }
}

