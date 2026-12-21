#![forbid(unsafe_code)]

use std::{convert::Infallible, io, time::Duration};

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use futures_util::stream;
use scarlett_runtime::js_date::{parse_js_date, to_iso_string};
use serde::Serialize;
use serde_json::{json, value::RawValue};
use sqlx::{Connection, PgConnection, PgPool, Postgres, QueryBuilder};
use tokio::{sync::Semaphore, time::timeout};
use tokio_util::bytes::Bytes;

use super::{
    factory_hono_query, factory_js_text::js_number, native_json, native_raw_json,
    observability_date_input::TIME_CLIP_MS, observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL,
};

#[cfg(test)]
#[path = "factory-scarlett-api-background-tasks-tests.rs"]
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
    "agentId",
    "status",
    "runId",
    "threadId",
    "resourceId",
    "toolName",
    "toolCallId",
    "fromDate",
    "toDate",
    "dateFilterBy",
    "orderBy",
    "orderDirection",
    "page",
    "perPage",
];
const STATUSES: &[&str] = &[
    "pending",
    "running",
    "suspended",
    "completed",
    "failed",
    "cancelled",
    "timed_out",
];
const DATE_COLUMNS: &[&str] = &["createdAt", "startedAt", "suspendedAt", "completedAt"];
const DIRECTIONS: &[&str] = &["asc", "desc"];
const TABLE: &str = "public.scarlett_background_tasks";
const MAX_TASK_ROWS: i64 = 1_000;
const MAX_TASK_BYTES: usize = 4 * 1024 * 1024;
const MAX_INPUT_BYTES: i64 = 4 * 1024 * 1024;
const PGLZ_MAX_EXPANSION: i64 = (18 + 255) / 3;
const LZ4_MAX_EXPANSION: i64 = 255;
const MAX_JSONB_NUMBER_BYTES: i64 = 4 * 1024 * 1024;
const MIN_READ_SERVER_VERSION: u32 = 140_000;
const READ_DEADLINE: Duration = Duration::from_secs(5);
static READ_ADMISSION: Semaphore = Semaphore::const_new(2);
const TEXT_COLUMNS: &[&str] = &[
    "id",
    "status",
    "tool_name",
    "tool_call_id",
    "agent_id",
    "thread_id",
    "resource_id",
    "run_id",
    r#""ownerId""#,
];
const JSONB_COLUMNS: &[&str] = &["args", "result", "error", "suspend_payload", "metadata"];
const PROJECTION: &str = r#"id, status, tool_name, tool_call_id, args, agent_id,
    thread_id, resource_id, run_id, result, error, retry_count, max_retries, timeout_ms,
    suspend_payload, "ownerId" AS owner_id, metadata,
    pg_catalog.timestamptz_send("createdAtZ") AS mirror_created_at,
    pg_catalog.timestamptz_send("startedAtZ") AS mirror_started_at,
    pg_catalog.timestamptz_send("completedAtZ") AS mirror_completed_at,
    pg_catalog.timestamptz_send("suspendedAtZ") AS mirror_suspended_at,
    pg_catalog.timestamptz_send("leaseExpiresAtZ") AS mirror_lease_expires_at,
    CASE WHEN "expiresAt" IS NOT NULL THEN pg_catalog.timestamptz_send("expiresAtZ") END AS mirror_expires_at,
    CASE WHEN "createdAtZ" IS NULL THEN pg_catalog.timestamp_send("createdAt") END AS legacy_created_at,
    CASE WHEN "startedAtZ" IS NULL THEN pg_catalog.timestamp_send("startedAt") END AS legacy_started_at,
    CASE WHEN "completedAtZ" IS NULL THEN pg_catalog.timestamp_send("completedAt") END AS legacy_completed_at,
    CASE WHEN "suspendedAtZ" IS NULL THEN pg_catalog.timestamp_send("suspendedAt") END AS legacy_suspended_at,
    CASE WHEN "leaseExpiresAtZ" IS NULL THEN pg_catalog.timestamp_send("leaseExpiresAt") END AS legacy_lease_expires_at,
    CASE WHEN "expiresAtZ" IS NULL THEN pg_catalog.timestamp_send("expiresAt") END AS legacy_expires_at"#;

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
    issues.push(QueryIssue {
        field,
        message: message.into(),
    });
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
    let options = allowed
        .iter()
        .map(|v| format!("\"{v}\""))
        .collect::<Vec<_>>()
        .join("|");
    add_issue(
        issues,
        field,
        format!("Invalid option: expected one of {options}"),
    );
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
            add_issue(
                issues,
                field,
                "Too small: expected int to be >=-9007199254740991",
            );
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
        if issues.is_empty() {
            Ok(filters)
        } else {
            Err(issues)
        }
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
                if field == "fromDate" {
                    self.from = date;
                } else {
                    self.to = date;
                }
            }
            "dateFilterBy" | "orderBy" => {
                if let Some(date) = enum_value(&raw, DATE_COLUMNS, field, issues) {
                    let column = DateColumn::parse(date);
                    if field == "dateFilterBy" {
                        self.date_column = column;
                    } else {
                        self.order_column = column;
                    }
                }
            }
            "orderDirection" => {
                self.descending = enum_value(&raw, DIRECTIONS, field, issues) == Some("desc")
            }
            "page" => self.page = parse_page(&query_string(&raw), field, issues),
            "perPage" => self.per_page = parse_page(&query_string(&raw), field, issues),
            _ => self.set_exact(field, raw, issues),
        }
    }

    fn set_exact(&mut self, field: &'static str, mut raw: Vec<String>, issues: &mut Issues) {
        if raw.len() != 1 {
            add_issue(
                issues,
                field,
                "Invalid input: expected string, received array",
            );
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
            conditions
                .push(*column)
                .push_unseparated(" = ")
                .push_bind_unseparated(value);
        }
        for (value, op) in [(self.from, " >= "), (self.to, " < ")] {
            if let Some(value) = value {
                conditions
                    .push(self.date_column.sql())
                    .push_unseparated(op)
                    .push_bind_unseparated(to_iso_string(value))
                    .push_unseparated("::text::timestamp");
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
    #[sqlx(json(nullable))]
    args: Option<Box<RawValue>>,
    agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_id: Option<String>,
    run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(json(nullable))]
    result: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(json(nullable))]
    error: Option<Box<RawValue>>,
    retry_count: i32,
    max_retries: i32,
    timeout_ms: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(json(nullable))]
    suspend_payload: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(json(nullable))]
    metadata: Option<Box<RawValue>>,
    #[serde(flatten)]
    #[sqlx(skip)]
    dates: TaskDates,
    #[serde(skip)]
    #[sqlx(flatten)]
    stored_dates: StoredDates,
}

type WireDate = Option<Option<String>>;
type PgTimestamp = Option<[u8; 8]>;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskDates {
    created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: WireDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_at: WireDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    suspended_at: WireDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease_expires_at: WireDate,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: WireDate,
}

#[derive(sqlx::FromRow)]
struct StoredDates {
    mirror_created_at: PgTimestamp,
    mirror_started_at: PgTimestamp,
    mirror_completed_at: PgTimestamp,
    mirror_suspended_at: PgTimestamp,
    mirror_lease_expires_at: PgTimestamp,
    mirror_expires_at: PgTimestamp,
    legacy_created_at: PgTimestamp,
    legacy_started_at: PgTimestamp,
    legacy_completed_at: PgTimestamp,
    legacy_suspended_at: PgTimestamp,
    legacy_lease_expires_at: PgTimestamp,
    legacy_expires_at: PgTimestamp,
}

fn task_date(mirror: PgTimestamp, legacy: PgTimestamp) -> WireDate {
    let Some(date) = mirror.or(legacy).map(i64::from_be_bytes) else {
        return None;
    };
    if matches!(date, i64::MIN | i64::MAX) {
        return Some(None);
    }
    const PG_EPOCH_MS: i64 = 946_684_800_000;
    let wall_ms = date.div_euclid(1000) + PG_EPOCH_MS;
    let instant = if mirror.is_some() {
        Some(wall_ms)
    } else {
        legacy_local_instant(wall_ms)
    };
    Some(
        instant
            .filter(|ms| ms.abs() <= TIME_CLIP_MS)
            .map(to_iso_string),
    )
}

fn legacy_local_instant(wall_ms: i64) -> Option<i64> {
    const CHRONO_SAFE_MS: i64 = 8_200_000_000_000_000;
    const YEAR_2400_MS: i64 = 13_569_465_600_000;
    const GREGORIAN_CYCLE_MS: i64 = 146_097 * 86_400_000;
    let local_wall = if wall_ms > CHRONO_SAFE_MS {
        YEAR_2400_MS + (wall_ms - YEAR_2400_MS).rem_euclid(GREGORIAN_CYCLE_MS)
    } else {
        wall_ms
    };
    let iso = to_iso_string(local_wall);
    let local = parse_js_date(iso.strip_suffix('Z')?)?;
    Some(wall_ms + (local - local_wall))
}

fn decode_task_json(value: Box<RawValue>) -> Result<Box<RawValue>, serde_json::Error> {
    let value = if value.get().starts_with('"') {
        let text = serde_json::from_str::<String>(value.get())?;
        RawValue::from_string(text).unwrap_or(value)
    } else {
        value
    };
    normalize_json_numbers(value)
}

fn normalize_json_numbers(value: Box<RawValue>) -> Result<Box<RawValue>, serde_json::Error> {
    let source = value.get();
    let mut cursor = 0;
    let mut quoted = false;
    let mut copied = 0;
    let mut normalized = String::new();
    let mut number_buffer = ryu_js::Buffer::new();
    while let Some(&byte) = source.as_bytes().get(cursor) {
        match byte {
            b'\\' if quoted => cursor += 2,
            b'"' => {
                quoted = !quoted;
                cursor += 1;
            }
            b'-' | b'0'..=b'9' if !quoted => {
                let start = cursor;
                cursor += source.as_bytes()[start..]
                    .iter()
                    .take_while(|byte| {
                        matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'-' | b'+')
                    })
                    .count();
                let token = &source[start..cursor];
                let number = token.parse::<f64>().unwrap_or(f64::NAN);
                let replacement = if number.is_finite() {
                    number_buffer.format(number)
                } else {
                    "null"
                };
                if token != replacement {
                    normalized.push_str(&source[copied..start]);
                    normalized.push_str(&replacement);
                    copied = cursor;
                }
            }
            _ => cursor += 1,
        }
    }
    if copied == 0 {
        return Ok(value);
    }
    normalized.push_str(&source[copied..]);
    RawValue::from_string(normalized)
}

impl Task {
    fn decode(&mut self) -> Result<(), serde_json::Error> {
        for field in [
            &mut self.args,
            &mut self.result,
            &mut self.error,
            &mut self.suspend_payload,
            &mut self.metadata,
        ] {
            *field = field.take().map(decode_task_json).transpose()?;
        }
        let stored = &self.stored_dates;
        self.dates = TaskDates {
            created_at: task_date(stored.mirror_created_at, stored.legacy_created_at).flatten(),
            started_at: task_date(stored.mirror_started_at, stored.legacy_started_at),
            completed_at: task_date(stored.mirror_completed_at, stored.legacy_completed_at),
            suspended_at: task_date(stored.mirror_suspended_at, stored.legacy_suspended_at),
            lease_expires_at: task_date(
                stored.mirror_lease_expires_at,
                stored.legacy_lease_expires_at,
            ),
            expires_at: task_date(stored.mirror_expires_at, stored.legacy_expires_at),
        };
        Ok(())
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
    #[error("Background task reads require PostgreSQL 14 or newer")]
    UnsupportedPostgresVersion,
    #[error("Background task reads are busy")]
    Busy,
    #[error("Background task read timed out")]
    Timeout,
    #[error(transparent)]
    Encode(#[from] serde_json::Error),
}

enum Selection<'a> {
    Task(&'a str),
    Page {
        filters: &'a Filters,
        offset: i64,
        limit: i64,
    },
}

impl Selection<'_> {
    fn push<'a>(
        &'a self,
        query: &mut QueryBuilder<'a, Postgres>,
        ordered: bool,
        project: impl FnOnce(&mut QueryBuilder<'a, Postgres>),
    ) {
        match self {
            Self::Task(id) => {
                query.push("SELECT ");
                project(query);
                query
                    .push(" FROM ")
                    .push(TABLE)
                    .push(" WHERE id = ")
                    .push_bind(*id);
            }
            Self::Page {
                filters,
                offset,
                limit,
            } => {
                let direction = if filters.descending { " DESC" } else { " ASC" };
                query
                    .push("WITH selected AS MATERIALIZED (SELECT id, ")
                    .push(filters.order_column.sql())
                    .push(" AS sort_key FROM ")
                    .push(TABLE);
                filters.push_where(query);
                query
                    .push(" ORDER BY sort_key")
                    .push(direction)
                    .push(", id ASC LIMIT ")
                    .push_bind(*limit)
                    .push(" OFFSET ")
                    .push_bind(*offset)
                    .push(") SELECT ");
                project(query);
                query
                    .push(" FROM ")
                    .push(TABLE)
                    .push(" JOIN selected USING (id)");
                if ordered {
                    query
                        .push(" ORDER BY selected.sort_key")
                        .push(direction)
                        .push(", id ASC");
                }
            }
        }
    }
}

fn project_input_budget(query: &mut QueryBuilder<'_, Postgres>) {
    query.push("count(*), COALESCE(sum(0::bigint");
    for &column in TEXT_COLUMNS {
        query
            .push(" + COALESCE(pg_catalog.octet_length(")
            .push(column)
            .push("), 0)");
    }
    for &column in JSONB_COLUMNS {
        query
            .push(" + CASE COALESCE(pg_catalog.pg_column_compression(")
            .push(column)
            .push("), 'uncompressed') WHEN 'uncompressed' THEN COALESCE(pg_catalog.pg_column_size(")
            .push(column)
            .push("), 0)::bigint WHEN 'pglz' THEN pg_catalog.pg_column_size(")
            .push(column)
            .push(")::bigint * ")
            .push_bind(PGLZ_MAX_EXPANSION)
            .push(" WHEN 'lz4' THEN pg_catalog.pg_column_size(")
            .push(column)
            .push(")::bigint * ")
            .push_bind(LZ4_MAX_EXPANSION)
            .push(" ELSE ")
            .push_bind(MAX_INPUT_BYTES + 1)
            .push(" END");
    }
    query.push("), 0)::bigint");
}

fn project_jsonb_number_budget(query: &mut QueryBuilder<'_, Postgres>) {
    query.push("COALESCE(sum(0::bigint");
    for &column in JSONB_COLUMNS {
        query.push(" + COALESCE((SELECT sum(pg_catalog.octet_length(n.value::text)) FROM pg_catalog.jsonb_path_query(")
            .push(column).push(", 'strict $.** ? (@.type() == \"number\")') AS n(value)), 0)");
    }
    query.push("), 0)::bigint");
}

async fn snapshot(
    connection: &mut PgConnection,
) -> Result<sqlx::Transaction<'_, Postgres>, ReadError> {
    let mut tx = connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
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
        if connection
            .server_version_num()
            .is_none_or(|version| version < MIN_READ_SERVER_VERSION)
        {
            return Err(ReadError::UnsupportedPostgresVersion);
        }
        connection.close_on_drop();
        let result = read(&mut connection).await;
        if result.is_ok() || matches!(result, Err(ReadError::BudgetExceeded)) {
            connection.return_to_pool().await;
        }
        result
    })
    .await
    .map_err(|_| ReadError::Timeout)?;
    match result {
        Err(ReadError::Database(sqlx::Error::Database(error)))
            if error.code().as_deref() == Some("57014") =>
        {
            Err(ReadError::Timeout)
        }
        other => other.and_then(render),
    }
}

async fn bounded_tasks(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    selection: Selection<'_>,
) -> Result<Vec<Task>, ReadError> {
    let mut budget = QueryBuilder::new("");
    selection.push(&mut budget, false, project_input_budget);
    let (rows, bytes) = budget
        .build_query_as::<(i64, i64)>()
        .fetch_one(&mut **tx)
        .await?;
    if rows > MAX_TASK_ROWS || bytes > MAX_INPUT_BYTES {
        return Err(ReadError::BudgetExceeded);
    }
    if rows == 0 {
        return Ok(Vec::new());
    }
    let mut number_budget = QueryBuilder::new("");
    selection.push(&mut number_budget, false, project_jsonb_number_budget);
    let number_bytes = number_budget
        .build_query_scalar::<i64>()
        .fetch_one(&mut **tx)
        .await?;
    if number_bytes > MAX_JSONB_NUMBER_BYTES {
        return Err(ReadError::BudgetExceeded);
    }
    let mut query = QueryBuilder::new("");
    selection.push(&mut query, true, |q| {
        q.push(PROJECTION);
    });
    let mut tasks = query.build_query_as::<Task>().fetch_all(&mut **tx).await?;
    tasks.iter_mut().try_for_each(Task::decode)?;
    Ok(tasks)
}

async fn read_list(
    connection: &mut PgConnection,
    filters: &Filters,
) -> Result<TaskList, ReadError> {
    let mut tx = snapshot(connection).await?;
    let mut count = QueryBuilder::new("SELECT COUNT(*) FROM ");
    count.push(TABLE);
    filters.push_where(&mut count);
    let total = count
        .build_query_scalar::<i64>()
        .fetch_one(&mut *tx)
        .await?;
    let offset = filters.offset();
    let remaining = total.saturating_sub(offset).max(0);
    let limit = filters
        .per_page
        .map_or(remaining, |per_page| per_page.min(remaining));
    let tasks = match limit {
        0 => Ok(Vec::new()),
        1..=MAX_TASK_ROWS => {
            bounded_tasks(
                &mut tx,
                Selection::Page {
                    filters,
                    offset,
                    limit,
                },
            )
            .await
        }
        _ => Err(ReadError::BudgetExceeded),
    };
    tx.rollback().await?;
    Ok(TaskList {
        tasks: tasks?,
        total,
    })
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
            return Err(io::Error::other(
                "Background task response exceeds read budget",
            ));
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
        if output.exhausted {
            ReadError::BudgetExceeded
        } else {
            ReadError::Encode(error)
        }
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
        ReadError::Busy | ReadError::UnsupportedPostgresVersion => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": error.to_string()}),
            headers,
        ),
        ReadError::Timeout => native_json(
            StatusCode::GATEWAY_TIMEOUT,
            json!({"error": error.to_string()}),
            headers,
        ),
        ReadError::Database(_) | ReadError::Encode(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal server error"}),
            headers,
        ),
    }
}

fn not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Background task not found"}),
        headers,
    )
}

pub(super) async fn list_tasks(
    pool: &PgPool,
    reads: BackgroundTaskReads,
    query: &str,
    headers: &HeaderMap,
) -> Response {
    let filters = match Filters::parse(query) {
        Ok(filters) => filters,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid query parameters", "issues": issues}),
                headers,
            );
        }
    };
    let result = match reads {
        BackgroundTaskReads::Unconfigured => json_response(&TaskList::default(), headers),
        BackgroundTaskReads::Enabled => {
            admitted_read(
                pool,
                async |connection| read_list(connection, &filters).await,
                |list| json_response(&list, headers),
            )
            .await
        }
    };
    match result {
        Ok(response) => response,
        Err(error) => read_error(error, headers),
    }
}

pub(super) async fn get_task(
    pool: &PgPool,
    reads: BackgroundTaskReads,
    path: &str,
    headers: &HeaderMap,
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
    )
    .await;
    match response {
        Ok(response) => response,
        Err(error) => read_error(error, headers),
    }
}
