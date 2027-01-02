use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgPool, Postgres};
use sqlx::types::Json;
use sqlx::{Column, Executor, PgConnection, Row, Statement, TypeInfo};
use tokio::sync::Semaphore;

use super::compile::{Compiled, Refusal, compile};
use super::{FabroError, QueryResult, RunRecords, Scope};

pub(super) const MAX_CONCURRENT_QUERIES: usize = 4;
pub(super) const MAX_RESULT_BYTES: usize = 8 * 1024 * 1024;
const MAX_COLUMNS: usize = 200;
const CLIENT_GRACE: Duration = Duration::from_secs(2);
const UNAVAILABLE: &str = "Insight queries are not available: the database role scarlett_insights_reader is missing or this server may not use it";

#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub timeout: Duration,
    pub max_rows: usize,
    pub max_bytes: usize,
}

impl From<Refusal> for FabroError {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::Unreadable(message) => Self::QueryFailed(message),
            Refusal::NotAllowed(message) => Self::QueryRejected(message),
        }
    }
}

pub(super) async fn run(
    pool: &PgPool,
    slots: &Semaphore,
    runs: &dyn RunRecords,
    scope: &Scope,
    sql: &str,
    limits: Limits,
) -> Result<QueryResult, FabroError> {
    let compiled = compile(sql, scope)?;
    let work = async {
        let _slot = slots
            .acquire()
            .await
            .map_err(|_| FabroError::Internal("insight query slots are closed".into()))?;
        let records = if compiled.reads_runs {
            Some(Value::Array(runs.insight_runs(scope.clone()).await?))
        } else {
            None
        };
        read(pool, scope, &compiled, records, limits).await
    };
    tokio::time::timeout(limits.timeout.saturating_add(CLIENT_GRACE), work)
        .await
        .map_err(|_| FabroError::Timeout)?
}

async fn read(
    pool: &PgPool,
    scope: &Scope,
    compiled: &Compiled,
    records: Option<Value>,
    limits: Limits,
) -> Result<QueryResult, FabroError> {
    let started = Instant::now();
    let mut connection: PoolConnection<Postgres> = pool.acquire().await?;
    connection.close_on_drop();
    restrict(&mut connection, scope, limits.timeout).await?;
    let statement = (&mut *connection)
        .prepare(&compiled.sql)
        .await
        .map_err(query_error)?;
    let columns: Vec<String> = statement
        .columns()
        .iter()
        .map(|column| column.name().to_owned())
        .collect();
    let types: Vec<String> = statement
        .columns()
        .iter()
        .map(|column| column.type_info().name().to_ascii_uppercase())
        .collect();
    drop(statement);
    if columns.len() > MAX_COLUMNS {
        return Err(FabroError::QueryRejected(format!(
            "A query can return at most {MAX_COLUMNS} columns"
        )));
    }
    let bounded = bounded_select(&compiled.sql, columns.len(), limits.max_rows);
    let mut query = sqlx::query(&bounded).persistent(false);
    if let Some(records) = records {
        query = query.bind(Json(records));
    }
    let mut stream = query.fetch(&mut *connection);
    let mut rows = Vec::new();
    let mut bytes = 0_usize;
    let mut truncated = false;
    while let Some(row) = stream.next().await {
        let cells: Vec<Option<String>> = row.map_err(query_error)?.try_get(0)?;
        bytes = cells
            .iter()
            .flatten()
            .fold(bytes, |total, cell| total.saturating_add(cell.len()));
        if rows.len() == limits.max_rows || bytes > limits.max_bytes {
            truncated = true;
            break;
        }
        rows.push(
            cells
                .into_iter()
                .zip(&types)
                .map(|(cell, kind)| cell.map_or(Value::Null, |cell| decode(cell, kind)))
                .collect(),
        );
    }
    drop(stream);
    let row_count = rows.len() as u64;
    Ok(QueryResult {
        columns,
        rows,
        elapsed: started.elapsed().as_secs_f64(),
        row_count,
        truncated,
    })
}

async fn restrict(
    connection: &mut PgConnection,
    scope: &Scope,
    timeout: Duration,
) -> Result<(), FabroError> {
    sqlx::raw_sql("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *connection)
        .await?;
    sqlx::query(
        "SELECT set_config('search_path', 'pg_catalog, pg_temp', true),
                set_config('standard_conforming_strings', 'on', true),
                set_config('DateStyle', 'ISO, YMD', true),
                set_config('IntervalStyle', 'postgres', true),
                set_config('TimeZone', 'UTC', true),
                set_config('work_mem', '16MB', true),
                set_config('max_parallel_workers_per_gather', '0', true),
                set_config('jit', 'off', true),
                set_config('row_security', 'on', true),
                set_config('scarlett.org_id', $1, true),
                set_config('scarlett.project_id', $2, true),
                set_config('statement_timeout', $3, true),
                CASE WHEN has_parameter_privilege('temp_file_limit', 'SET')
                     THEN set_config('temp_file_limit', '256MB', true) END",
    )
    .bind(&scope.org_id)
    .bind(scope.project_id.to_string())
    .bind(timeout.as_millis().max(1).to_string())
    .execute(&mut *connection)
    .await?;
    sqlx::raw_sql("SET LOCAL ROLE scarlett_insights_reader")
        .execute(&mut *connection)
        .await
        .map_err(|error| match &error {
            sqlx::Error::Database(_) => FabroError::Unavailable(UNAVAILABLE.into()),
            _ => FabroError::Database(error),
        })?;
    let trusted: bool = sqlx::query_scalar(
        "SELECT rolname = 'scarlett_insights_reader' AND NOT rolsuper AND NOT rolbypassrls
         FROM pg_catalog.pg_roles WHERE rolname = current_user",
    )
    .fetch_one(&mut *connection)
    .await?;
    if !trusted {
        return Err(FabroError::Unavailable(
            "Insight queries are not available: the role scarlett_insights_reader may bypass project isolation".into(),
        ));
    }
    Ok(())
}

fn bounded_select(sql: &str, columns: usize, max_rows: usize) -> String {
    let names: Vec<String> = (1..=columns).map(|index| format!("c{index}")).collect();
    let cells: Vec<String> = names
        .iter()
        .map(|name| format!("CAST(q.{name} AS pg_catalog.text)"))
        .collect();
    format!(
        "SELECT scarlett_insights.bounded_row(ARRAY[{}]) FROM ({sql}) AS q({}) LIMIT {}",
        cells.join(", "),
        names.join(", "),
        max_rows.saturating_add(1)
    )
}

fn query_error(error: sqlx::Error) -> FabroError {
    let sqlx::Error::Database(database) = &error else {
        return FabroError::Database(error);
    };
    let code = database.code();
    let code = code.as_deref().unwrap_or_default();
    match code {
        "57014" => FabroError::Timeout,
        "54000" => {
            FabroError::QueryRejected("A value or row of the result is larger than 256 KiB".into())
        }
        "53400" => {
            FabroError::QueryRejected("The query needs more temporary space than allowed".into())
        }
        "42501" => FabroError::QueryRejected("The query reads data it may not use".into()),
        _ if code.starts_with("22") || code.starts_with("42") => {
            FabroError::QueryFailed(format!("Bad SQL or query error: {}", database.message()))
        }
        _ => FabroError::QueryFailed("Bad SQL or query error".into()),
    }
}

fn decode(cell: String, kind: &str) -> Value {
    match kind {
        "BOOL" => Value::Bool(cell == "true"),
        "INT2" | "INT4" | "INT8" | "FLOAT4" | "FLOAT8" | "NUMERIC" => number(cell),
        "TIMESTAMP" => Value::String(
            cell.parse::<jiff::civil::DateTime>()
                .map(|found| format!("{found:.6}Z"))
                .unwrap_or(cell),
        ),
        "TIMESTAMPTZ" => Value::String(
            cell.parse::<jiff::Timestamp>()
                .map(super::timestamp)
                .unwrap_or(cell),
        ),
        _ => Value::String(cell),
    }
}

fn number(cell: String) -> Value {
    if let Ok(whole) = cell.parse::<i64>() {
        return Value::from(whole);
    }
    cell.parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::String(cell), Value::Number)
}
