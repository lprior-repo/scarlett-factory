use super::group::build_group_sql;
use super::offset::OffsetPlan;
use super::sql::{build_offset_sql, build_sql};
use super::super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL;
use super::{MAX_TRACE_BYTES, Plan};
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::Connection;

#[derive(Debug)]
pub(super) enum ReadFailure {
    Database(sqlx::Error),
    Budget,
}

impl From<sqlx::Error> for ReadFailure {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

pub(super) struct TracePage {
    pub(super) rows: Vec<String>,
    pub(super) has_more: bool,
}

pub(super) struct OffsetPage {
    pub(super) rows: Vec<String>,
    pub(super) total: i64,
}

pub(super) enum QueryOutcome {
    Keyset(TracePage),
    Offset(OffsetPage),
}

pub(super) async fn run_query(
    pool: &sqlx::PgPool,
    plan: &Plan,
) -> Result<QueryOutcome, ReadFailure> {
    // Acquire and mark close-on-drop before BEGIN so a connection cancelled
    // mid-BEGIN is discarded rather than returned to the pool dirty.
    let mut connection = pool.acquire().await?;
    connection.close_on_drop();
    let mut transaction = connection.begin_with("BEGIN READ ONLY").await?;
    let outcome = async {
        if plan.offset.is_some() {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        match &plan.offset {
            Some(offset) => {
                fetch_offset(&mut *transaction, plan, offset)
                    .await
                    .map(QueryOutcome::Offset)
            }
            None => fetch_query(&mut *transaction, plan).await.map(QueryOutcome::Keyset),
        }
    }
    .await;
    match transaction.rollback().await {
        Ok(()) => connection.return_to_pool().await,
        Err(error) => {
            tracing::warn!(%error, "Trace query transaction did not close cleanly");
            return outcome.and(Err(ReadFailure::Database(error)));
        }
    }
    outcome
}

async fn fetch_offset(
    connection: &mut sqlx::postgres::PgConnection,
    plan: &Plan,
    offset: &OffsetPlan,
) -> Result<OffsetPage, ReadFailure> {
    let (count_sql, data_sql, binds, _, _) = build_offset_sql(plan, offset);
    let mut count_query = sqlx::query_scalar::<_, i64>(&count_sql);
    count_query = count_query.bind(&plan.from_iso).bind(&plan.to_iso);
    for value in &binds {
        count_query = match value {
            Value::String(text) => count_query.bind(text),
            Value::Number(number) => count_query.bind(number.as_f64().unwrap_or_default()),
            Value::Bool(flag) => count_query.bind(flag),
            other => count_query.bind(other),
        };
    }
    let total: i64 = count_query.fetch_one(&mut *connection).await?;
    let mut data_query = sqlx::query_as::<_, (Option<String>,)>(&data_sql);
    data_query = data_query.bind(&plan.from_iso).bind(&plan.to_iso);
    for value in &binds {
        data_query = match value {
            Value::String(text) => data_query.bind(text),
            Value::Number(number) => data_query.bind(number.as_f64().unwrap_or_default()),
            Value::Bool(flag) => data_query.bind(flag),
            other => data_query.bind(other),
        };
    }
    data_query = data_query.bind(offset.per_page).bind(offset.offset_bind);
    let mut stream = data_query.fetch(connection);
    let mut rows = Vec::new();
    let mut bytes = 0;
    while let Some(row) = stream.try_next().await? {
        let trace = row.0.ok_or(ReadFailure::Budget)?;
        bytes += trace.len();
        if bytes > MAX_TRACE_BYTES {
            return Err(ReadFailure::Budget);
        }
        rows.push(trace);
    }
    Ok(OffsetPage { rows, total })
}

async fn fetch_query(
    connection: &mut sqlx::postgres::PgConnection,
    plan: &Plan,
) -> Result<TracePage, ReadFailure> {
    let (sql, plan_binds) = if plan.grouped {
        build_group_sql(plan)
    } else {
        build_sql(plan)
    };
    let mut query = sqlx::query_as::<_, (bool, Option<String>)>(&sql);
    query = query.bind(&plan.from_iso).bind(&plan.to_iso);
    for value in &plan_binds {
        query = match value {
            Value::String(text) => query.bind(text),
            Value::Number(number) => query.bind(number.as_f64().unwrap_or_default()),
            Value::Bool(flag) => query.bind(flag),
            other => query.bind(other),
        };
    }
    if let (Some(sort), Some(trace)) = (&plan.cursor_sort, &plan.cursor_trace) {
        query = query.bind(sort).bind(trace);
    }
    query = query.bind(plan.limit + 1);
    let mut stream = query.fetch(connection);
    let mut bytes = 0;
    let mut page = TracePage {
        rows: Vec::new(),
        has_more: false,
    };
    while let Some((lookahead, row)) = stream.try_next().await? {
        if lookahead {
            page.has_more = true;
            continue;
        }
        let row = row.ok_or(ReadFailure::Budget)?;
        bytes += row.len();
        if bytes > MAX_TRACE_BYTES {
            return Err(ReadFailure::Budget);
        }
        page.rows.push(row);
    }
    Ok(page)
}