#![forbid(unsafe_code)]

use std::{convert::Infallible, io, time::Duration};

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use chrono::{DateTime, NaiveDateTime, Utc};
use factory_decisions::js_date::{parse_js_date, to_iso_string};
use futures_util::stream;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, Postgres, QueryBuilder};
use tokio::{sync::Semaphore, time::timeout};
use tokio_util::bytes::Bytes;

use super::{
    factory_hono_query, factory_js_text::js_number, native_json, native_raw_json,
    observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL,
};

#[cfg(test)]
#[path = "factory-mastra-api-background-tasks-tests.rs"]
mod tests;

#[derive(Clone, Copy, Default)]
pub(crate) enum BackgroundTaskReads {
    #[default]
    Unconfigured,
    Enabled,
}

impl BackgroundTaskReads {
    pub(crate) fn from_setting(setting: Option<&str>) -> Self {
        match setting {
            Some("yes") => Self::Enabled,
            _ => Self::Unconfigured,
        }
    }
}

pub(super) async fn handle(request: Request) -> Response {
    let body = Body::from_stream(stream::pending::<Result<Bytes, Infallible>>());
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    response.headers_mut().insert(
        header::TRANSFER_ENCODING,
        HeaderValue::from_static("chunked"),
    );
    super::factory_health::add_cors(request.headers(), response.headers_mut());
    response
}

const FILTER_KEYS: &[&str] = &[
    "agentId", "status", "runId", "threadId", "resourceId", "toolName", "toolCallId",
    "fromDate", "toDate", "dateFilterBy", "orderBy", "orderDirection", "page", "perPage",
];
const STATUSES: &[&str] = &[
    "pending", "running", "suspended", "completed", "failed", "cancelled", "timed_out",
];
const DATE_COLUMNS: &[&str] = &["createdAt", "startedAt", "suspendedAt", "completedAt"];
const DIRECTIONS: &[&str] = &["asc", "desc"];
const TABLE: &str = "public.mastra_background_tasks";
const MAX_TASK_ROWS: i64 = 1_000;
const MAX_TASK_BYTES: usize = 4 * 1024 * 1024;
const READ_DEADLINE: Duration = Duration::from_secs(5);
static READ_ADMISSION: Semaphore = Semaphore::const_new(2);
const PROJECTION: &str = r#"SELECT id, status, tool_name, tool_call_id, args, agent_id,
    thread_id, resource_id, run_id, result, error, retry_count, max_retries, timeout_ms,
    suspend_payload, "ownerId" AS owner_id, metadata,
    "createdAtZ" AS created_at, "startedAtZ" AS started_at,
    "completedAtZ" AS completed_at, "suspendedAtZ" AS suspended_at,
    "leaseExpiresAtZ" AS lease_expires_at,
    CASE WHEN "expiresAt" IS NOT NULL THEN "expiresAtZ" END AS expires_at,
    CASE WHEN "createdAtZ" IS NULL THEN "createdAt" END AS legacy_created_at,
    CASE WHEN "startedAtZ" IS NULL THEN "startedAt" END AS legacy_started_at,
    CASE WHEN "completedAtZ" IS NULL THEN "completedAt" END AS legacy_completed_at,
    CASE WHEN "suspendedAtZ" IS NULL THEN "suspendedAt" END AS legacy_suspended_at,
    CASE WHEN "leaseExpiresAtZ" IS NULL THEN "leaseExpiresAt" END AS legacy_lease_expires_at,
    CASE WHEN "expiresAtZ" IS NULL THEN "expiresAt" END AS legacy_expires_at FROM "#;

#[derive(Default)]
struct Filters {
    exact: Vec<(&'static str, String)>,
    from: Option<i64>,
    to: Option<i64>,
    date_column: DateColumn,
    order_column: DateColumn,
    descending: bool,
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Default)]
enum DateColumn {
    #[default]
    Created,
    Started,
    Suspended,
    Completed,
}

impl DateColumn {
    fn parse(value: &str) -> Self {
        match value {
            "startedAt" => Self::Started,
            "suspendedAt" => Self::Suspended,
            "completedAt" => Self::Completed,
            _ => Self::Created,
        }
    }

    fn sql(&self) -> &'static str {
        match self {
            Self::Created => r#""createdAt""#,
            Self::Started => r#""startedAt""#,
            Self::Suspended => r#""suspendedAt""#,
            Self::Completed => r#""completedAt""#,
        }
    }
}

#[derive(Serialize)]
struct QueryIssue {
    field: &'static str,
    message: String,
}

type Issues = Vec<QueryIssue>;

fn add_issue(issues: &mut Issues, field: &'static str, message: impl Into<String>) {
    issues.push(QueryIssue { field, message: message.into() });
}

fn enum_value<'a>(
    raw: &'a [String],
    allowed: &[&str],
    field: &'static str,
    issues: &mut Issues,
) -> Option<&'a str> {
    if let [value] = raw
        && allowed.contains(&value.as_str())
    {
        return Some(value);
    }
    let options = allowed.iter().map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join("|");
    add_issue(issues, field, format!("Invalid option: expected one of {options}"));
    None
}

fn parse_page(raw: &str, field: &'static str, issues: &mut Issues) -> Option<i64> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    let number = js_number(Some(raw));
    let message = if number.is_nan() {
        "Invalid input: expected number, received NaN"
    } else if number == f64::INFINITY {
        "Invalid input: expected number, received Infinity"
    } else if number == f64::NEG_INFINITY {
        "Invalid input: expected number, received -Infinity"
    } else if number.fract() != 0.0 {
        "Invalid input: expected int, received number"
    } else if number > MAX_SAFE_INTEGER {
        "Too big: expected int to be <=9007199254740991"
    } else if number < 0.0 {
        if number < -MAX_SAFE_INTEGER {
            add_issue(issues, field, "Too small: expected int to be >=-9007199254740991");
        }
        "Too small: expected number to be >=0"
    } else {
        return Some(number as i64);
    };
    add_issue(issues, field, message);
    None
}

fn exact_column(field: &str) -> Option<&'static str> {
    match field {
        "agentId" => Some("agent_id"),
        "runId" => Some("run_id"),
        "threadId" => Some("thread_id"),
        "resourceId" => Some("resource_id"),
        "toolName" => Some("tool_name"),
        "toolCallId" => Some("tool_call_id"),
        _ => None,
    }
}

fn query_string(raw: &[String]) -> std::borrow::Cow<'_, str> {
    match raw {
        [value] => value.as_str().into(),
        _ => raw.join(",").into(),
    }
}

impl Filters {
    fn parse(query: &str) -> Result<Self, Issues> {
        let mut values = factory_hono_query::project(Some(query), FILTER_KEYS);
        let mut issues = Vec::new();
        let mut filters = Self::default();
        for &field in FILTER_KEYS {
            if let Some(raw) = values.shift_remove(field) {
                filters.set(field, raw, &mut issues);
            }
        }
        if issues.is_empty() { Ok(filters) } else { Err(issues) }
    }

    fn set(&mut self, field: &'static str, raw: Vec<String>, issues: &mut Issues) {
        match field {
            "status" => {
                if let Some(status) = enum_value(&raw, STATUSES, field, issues) {
                    self.exact.push(("status", status.to_owned()));
                }
            }
            "fromDate" | "toDate" => {
                let date = parse_js_date(&query_string(&raw));
                if date.is_none() {
                    add_issue(issues, field, "Invalid input: expected date, received Date");
                }
                if field == "fromDate" { self.from = date; } else { self.to = date; }
            }
            "dateFilterBy" | "orderBy" => {
                if let Some(date) = enum_value(&raw, DATE_COLUMNS, field, issues) {
                    let column = DateColumn::parse(date);
                    if field == "dateFilterBy" { self.date_column = column; } else { self.order_column = column; }
                }
            }
            "orderDirection" => self.descending = enum_value(&raw, DIRECTIONS, field, issues) == Some("desc"),
            "page" => self.page = parse_page(&query_string(&raw), field, issues),
            "perPage" => self.per_page = parse_page(&query_string(&raw), field, issues),
            _ => self.set_exact(field, raw, issues),
        }
    }

    fn set_exact(&mut self, field: &'static str, mut raw: Vec<String>, issues: &mut Issues) {
        if raw.len() != 1 {
            add_issue(issues, field, "Invalid input: expected string, received array");
        } else if let (Some(column), Some(value)) = (exact_column(field), raw.pop())
            && !value.is_empty()
        {
            self.exact.push((column, value));
        }
    }

    fn push_where<'a>(&'a self, query: &mut QueryBuilder<'a, Postgres>) {
        if self.exact.is_empty() && self.from.is_none() && self.to.is_none() {
            return;
        }
        query.push(" WHERE ");
        let mut conditions = query.separated(" AND ");
        for (column, value) in &self.exact {
            conditions.push(*column).push_unseparated(" = ").push_bind_unseparated(value);
        }
        for (value, op) in [(self.from, " >= "), (self.to, " < ")] {
            if let Some(value) = value {
                conditions.push(self.date_column.sql()).push_unseparated(op)
                    .push_bind_unseparated(to_iso_string(value)).push_unseparated("::text::timestamp");
            }
        }
    }

    fn offset(&self) -> i64 {
        match (self.page, self.per_page) {
            (Some(page), Some(per_page)) => page.saturating_mul(per_page),
            _ => 0,
        }
    }
}

#[derive(Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: String,
    status: String,
    tool_name: String,
    tool_call_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    args: Option<Value>,
    agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_id: Option<String>,
    run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Value>,
    #[serde(serialize_with = "serialize_optional_date")]
    created_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_optional_date")]
    started_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_optional_date")]
    completed_at: Option<DateTime<Utc>>,
    retry_count: i32,
    max_retries: i32,
    timeout_ms: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    suspend_payload: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_optional_date")]
    suspended_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_optional_date")]
    lease_expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "serialize_optional_date")]
    expires_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<Value>,
    #[serde(skip)]
    legacy_created_at: Option<NaiveDateTime>,
    #[serde(skip)]
    legacy_started_at: Option<NaiveDateTime>,
    #[serde(skip)]
    legacy_completed_at: Option<NaiveDateTime>,
    #[serde(skip)]
    legacy_suspended_at: Option<NaiveDateTime>,
    #[serde(skip)]
    legacy_lease_expires_at: Option<NaiveDateTime>,
    #[serde(skip)]
    legacy_expires_at: Option<NaiveDateTime>,
}

fn serialize_optional_date<S: Serializer>(date: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error> {
    match date.map(|date| date.timestamp_millis()) {
        Some(ms) if ms.abs() <= super::observability_date_input::TIME_CLIP_MS => {
            serializer.serialize_str(&to_iso_string(ms))
        }
        _ => serializer.serialize_none(),
    }
}

fn read_legacy_date(date: NaiveDateTime) -> Option<DateTime<Utc>> {
    let iso = to_iso_string(date.and_utc().timestamp_millis());
    let millis = parse_js_date(iso.strip_suffix('Z')?)?;
    DateTime::from_timestamp_millis(millis)
}

fn parse_stored_json(value: Value) -> Value {
    match value {
        Value::String(raw) => match serde_json::from_str(&raw) {
            Ok(parsed) => parsed,
            Err(_) => Value::String(raw),
        },
        other => other,
    }
}

impl Task {
    fn decode(&mut self) {
        for field in [&mut self.args, &mut self.result, &mut self.error, &mut self.suspend_payload, &mut self.metadata] {
            *field = field.take().filter(|value| !value.is_null()).map(parse_stored_json);
        }
        for (mirror, fallback) in [
            (&mut self.created_at, self.legacy_created_at),
            (&mut self.started_at, self.legacy_started_at),
            (&mut self.completed_at, self.legacy_completed_at),
            (&mut self.suspended_at, self.legacy_suspended_at),
            (&mut self.lease_expires_at, self.legacy_lease_expires_at),
            (&mut self.expires_at, self.legacy_expires_at),
        ] {
            if mirror.is_none() {
                *mirror = fallback.and_then(read_legacy_date);
            }
        }
    }
}

#[derive(Default, Serialize)]
struct TaskList {
    tasks: Vec<Task>,
    total: i64,
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Background task response exceeds read budget")]
    BudgetExceeded,
    #[error("Background task reads are busy")]
    Busy,
    #[error("Background task read timed out")]
    Timeout,
    #[error(transparent)]
    Encode(#[from] serde_json::Error),
}

enum Selection<'a> {
    Task(&'a str),
    Page { filters: &'a Filters, offset: i64, limit: i64 },
}

impl Selection<'_> {
    fn push<'a>(&'a self, query: &mut QueryBuilder<'a, Postgres>, ordered: bool) {
        match self {
            Self::Task(id) => {
                query.push(PROJECTION).push(TABLE).push(" WHERE id = ").push_bind(*id);
            }
            Self::Page { filters, offset, limit } => {
                let direction = if filters.descending { " DESC" } else { " ASC" };
                query.push("WITH selected AS MATERIALIZED (SELECT id, ")
                    .push(filters.order_column.sql()).push(" AS sort_key FROM ").push(TABLE);
                filters.push_where(query);
                query.push(" ORDER BY sort_key").push(direction).push(", id ASC LIMIT ")
                    .push_bind(*limit).push(" OFFSET ").push_bind(*offset).push(") ")
                    .push(PROJECTION).push(TABLE).push(" JOIN selected USING (id)");
                if ordered {
                    query.push(" ORDER BY selected.sort_key").push(direction).push(", id ASC");
                }
            }
        }
    }
}

async fn snapshot(connection: &mut PgConnection) -> Result<sqlx::Transaction<'_, Postgres>, ReadError> {
    let mut tx = connection.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?;
    sqlx::query(STATEMENT_TIMEOUT_SQL).execute(&mut *tx).await?;
    Ok(tx)
}

async fn admitted_read<T>(
    pool: &PgPool,
    read: impl AsyncFnOnce(&mut PgConnection) -> Result<T, ReadError>,
    render: impl FnOnce(T) -> Result<Response, ReadError>,
) -> Result<Response, ReadError> {
    let _permit = READ_ADMISSION.try_acquire().map_err(|_| ReadError::Busy)?;
    let result = timeout(READ_DEADLINE, async {
        let mut connection = pool.acquire().await?;
        connection.close_on_drop();
        let result = read(&mut connection).await;
        if result.is_ok() || matches!(result, Err(ReadError::BudgetExceeded)) {
            connection.return_to_pool().await;
        }
        result
    }).await.map_err(|_| ReadError::Timeout)?;
    match result {
        Err(ReadError::Database(sqlx::Error::Database(error)))
            if error.code().as_deref() == Some("57014") => Err(ReadError::Timeout),
        other => other.and_then(render),
    }
}

async fn bounded_tasks(
    tx: &mut sqlx::Transaction<'_, Postgres>, selection: Selection<'_>,
) -> Result<Vec<Task>, ReadError> {
    let mut budget = QueryBuilder::new(
        "SELECT count(*), COALESCE(sum(octet_length(row_to_json(selected)::text)), 0) FROM (",
    );
    selection.push(&mut budget, false);
    budget.push(") AS selected");
    let (rows, bytes) = budget
        .build_query_as::<(i64, i64)>()
        .fetch_one(&mut **tx)
        .await?;
    if rows > MAX_TASK_ROWS || usize::try_from(bytes).map_or(true, |size| size > MAX_TASK_BYTES) {
        return Err(ReadError::BudgetExceeded);
    }
    if rows == 0 {
        return Ok(Vec::new());
    }
    let mut query = QueryBuilder::new("");
    selection.push(&mut query, true);
    let mut tasks = query.build_query_as::<Task>().fetch_all(&mut **tx).await?;
    tasks.iter_mut().for_each(Task::decode);
    Ok(tasks)
}

async fn read_list(connection: &mut PgConnection, filters: &Filters) -> Result<TaskList, ReadError> {
    let mut tx = snapshot(connection).await?;
    let mut count = QueryBuilder::new("SELECT COUNT(*) FROM ");
    count.push(TABLE);
    filters.push_where(&mut count);
    let total = count.build_query_scalar::<i64>().fetch_one(&mut *tx).await?;
    let offset = filters.offset();
    let remaining = total.saturating_sub(offset).max(0);
    let limit = filters.per_page.map_or(remaining, |per_page| per_page.min(remaining));
    let tasks = match limit {
        0 => Ok(Vec::new()),
        1..=MAX_TASK_ROWS => bounded_tasks(&mut tx, Selection::Page { filters, offset, limit }).await,
        _ => Err(ReadError::BudgetExceeded),
    };
    tx.rollback().await?;
    Ok(TaskList { tasks: tasks?, total })
}

async fn read_task(connection: &mut PgConnection, id: &str) -> Result<Option<Task>, ReadError> {
    let mut tx = snapshot(connection).await?;
    let tasks = bounded_tasks(&mut tx, Selection::Task(id)).await;
    tx.rollback().await?;
    Ok(tasks?.pop())
}

#[derive(Default)]
struct LimitedJson {
    bytes: Vec<u8>,
    exhausted: bool,
}

impl io::Write for LimitedJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_TASK_BYTES - self.bytes.len() {
            self.exhausted = true;
            return Err(io::Error::other("Background task response exceeds read budget"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json_response(body: &impl Serialize, headers: &HeaderMap) -> Result<Response, ReadError> {
    let mut output = LimitedJson::default();
    serde_json::to_writer(&mut output, body).map_err(|error| {
        if output.exhausted { ReadError::BudgetExceeded } else { ReadError::Encode(error) }
    })?;
    Ok(native_raw_json(StatusCode::OK, output.bytes, headers))
}

fn read_error(error: ReadError, headers: &HeaderMap) -> Response {
    match error {
        ReadError::BudgetExceeded => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Background task response exceeds read budget"}),
            headers,
        ),
        ReadError::Busy => native_json(
            StatusCode::SERVICE_UNAVAILABLE, json!({"error": error.to_string()}), headers,
        ),
        ReadError::Timeout => native_json(
            StatusCode::GATEWAY_TIMEOUT, json!({"error": error.to_string()}), headers,
        ),
        ReadError::Database(_) | ReadError::Encode(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal server error"}),
            headers,
        ),
    }
}

fn not_found(headers: &HeaderMap) -> Response {
    native_json(StatusCode::NOT_FOUND, json!({"error": "Background task not found"}), headers)
}

pub(super) async fn list_tasks(
    pool: &PgPool, reads: BackgroundTaskReads, query: &str, headers: &HeaderMap,
) -> Response {
    let filters = match Filters::parse(query) {
        Ok(filters) => filters,
        Err(issues) => return native_json(StatusCode::BAD_REQUEST, json!({"error": "Invalid query parameters", "issues": issues}), headers),
    };
    let result = match reads {
        BackgroundTaskReads::Unconfigured => json_response(&TaskList::default(), headers),
        BackgroundTaskReads::Enabled => admitted_read(
            pool,
            async |connection| read_list(connection, &filters).await,
            |list| json_response(&list, headers),
        ).await,
    };
    match result {
        Ok(response) => response,
        Err(error) => read_error(error, headers),
    }
}

pub(super) async fn get_task(
    pool: &PgPool, reads: BackgroundTaskReads, path: &str, headers: &HeaderMap,
) -> Response {
    let (BackgroundTaskReads::Enabled, Some(segment)) =
        (reads, path.strip_prefix("/api/background-tasks/"))
    else {
        return not_found(headers);
    };
    let id = super::decode_uri_component(segment);
    let response = admitted_read(
        pool,
        async |connection| read_task(connection, &id).await,
        |task| match task {
            Some(task) => json_response(&task, headers),
            None => Ok(not_found(headers)),
        },
    ).await;
    match response {
        Ok(response) => response,
        Err(error) => read_error(error, headers),
    }
}
