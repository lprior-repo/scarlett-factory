use super::super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL;
use super::super::observability_scope::ObservabilityScope;
use super::delta;
use super::group::build_group_sql;
use super::offset::OffsetPlan;
use super::sql::{build_offset_sql, build_sql};
use super::{MAX_TRACE_BYTES, Plan};
use futures_util::TryStreamExt;
use serde_json::Value;
use sqlx::{Connection, Postgres, postgres::PgArguments, query::QueryAs};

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
    pub(super) horizon: i64,
}

pub(super) enum QueryOutcome {
    Keyset(TracePage),
    Offset(OffsetPage),
    Delta(delta::Page),
}

pub(super) async fn run_query(
    pool: &sqlx::PgPool,
    plan: &Plan,
    delta: Option<delta::Selection>,
    scope: &ObservabilityScope,
) -> Result<QueryOutcome, ReadFailure> {
    let mut connection = pool.acquire().await?;
    connection.close_on_drop();
    let begin = if plan.offset.is_some() || delta.is_some() {
        "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"
    } else {
        "BEGIN READ ONLY"
    };
    let mut transaction = connection.begin_with(begin).await?;
    let outcome = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await?;
        match (delta, &plan.offset) {
            (Some(delta), _) => delta::fetch(&mut transaction, plan, delta, scope)
                .await
                .map(QueryOutcome::Delta),
            (None, Some(offset)) => fetch_offset(&mut transaction, plan, offset, scope)
                .await
                .map(QueryOutcome::Offset),
            (None, None) => fetch_query(&mut transaction, plan, scope)
                .await
                .map(QueryOutcome::Keyset),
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
    scope: &ObservabilityScope,
) -> Result<OffsetPage, ReadFailure> {
    let horizon = delta::read_horizon(connection).await?;
    let (count_sql, data_sql, binds, _, _) = build_offset_sql(plan, offset, scope);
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
    if total <= offset.offset_bind {
        return Ok(OffsetPage {
            rows: Vec::new(),
            total,
            horizon,
        });
    }
    let mut data_query = sqlx::query_as::<_, (Option<String>,)>(&data_sql);
    data_query = data_query.bind(&plan.from_iso).bind(&plan.to_iso);
    for value in &binds {
        data_query = bind_predicate(data_query, value);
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
    Ok(OffsetPage {
        rows,
        total,
        horizon,
    })
}

pub(super) fn bind_predicate<'q, O>(
    query: QueryAs<'q, Postgres, O, PgArguments>,
    value: &'q Value,
) -> QueryAs<'q, Postgres, O, PgArguments> {
    match value {
        Value::String(text) => query.bind(text),
        Value::Number(number) => query.bind(number.as_f64().unwrap_or_default()),
        Value::Bool(flag) => query.bind(flag),
        other => query.bind(other),
    }
}

async fn fetch_query(
    connection: &mut sqlx::postgres::PgConnection,
    plan: &Plan,
    scope: &ObservabilityScope,
) -> Result<TracePage, ReadFailure> {
    let (sql, plan_binds) = if plan.grouped {
        build_group_sql(plan, scope)
    } else {
        build_sql(plan, scope)
    };
    let mut query = sqlx::query_as::<_, (bool, Option<String>)>(&sql);
    query = query.bind(&plan.from_iso).bind(&plan.to_iso);
    for value in &plan_binds {
        query = bind_predicate(query, value);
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
