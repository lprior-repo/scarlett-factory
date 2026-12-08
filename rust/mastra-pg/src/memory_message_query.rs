//! SQL for message listing: the shared row filter, ordered fetches and counts.
//! Metadata filters are applied in Rust after fetching, as the list contract requires.

use serde_json::{Map, Value};
use sqlx::{Postgres, QueryBuilder, Row};

use crate::memory_messages::{
    MESSAGE_COLUMNS, MemoryMessage, ORDER_KEY, RAW_CREATED_AT, message_from_row,
};
use crate::memory_threads::{MESSAGES, MemoryThreadError};

/// Inclusive or exclusive bounds on `createdAt`; each bound is optional.
#[derive(Clone, Copy, Debug, Default)]
pub struct DateRange<'a> {
    pub start: Option<&'a str>,
    pub start_exclusive: bool,
    pub end: Option<&'a str>,
    pub end_exclusive: bool,
}

/// The rows a list request selects, before paging.
#[derive(Clone, Copy, Debug)]
pub struct MessageFilter<'a> {
    pub thread_ids: &'a [String],
    pub resource_id: Option<&'a str>,
    pub date_range: Option<DateRange<'a>>,
    pub desc: bool,
}

/// One ordered page of `filter`. With `with_total`, the filter's row count rides on the same
/// statement as a scalar subquery, so page and total share one snapshot; it is `None` when
/// the page is empty and the caller must count separately.
pub(crate) async fn fetch_page<'e>(
    executor: impl sqlx::Executor<'e, Database = Postgres>,
    filter: &MessageFilter<'_>,
    limit: Option<i64>,
    offset: i64,
    with_total: bool,
) -> Result<(Vec<MemoryMessage>, Option<i64>), MemoryThreadError> {
    let dir = if filter.desc { "DESC" } else { "ASC" };
    let mut qb = QueryBuilder::new(format!("SELECT {MESSAGE_COLUMNS}"));
    if with_total {
        qb.push(format!(", (SELECT COUNT(*) FROM {MESSAGES} WHERE "));
        push_filter(&mut qb, filter);
        qb.push(r#") AS "__total""#);
    }
    qb.push(format!(" FROM {MESSAGES} WHERE "));
    push_filter(&mut qb, filter);
    qb.push(format!(" ORDER BY {RAW_CREATED_AT} {dir}, id {dir}"));
    if let Some(limit) = limit {
        qb.push(" LIMIT ").push_bind(limit);
    }
    if offset > 0 {
        qb.push(" OFFSET ").push_bind(offset);
    }
    let rows = qb.build().fetch_all(executor).await?;
    let total = match rows.first() {
        Some(row) if with_total => Some(row.try_get::<i64, _>("__total")?),
        _ => None,
    };
    let messages = rows
        .iter()
        .map(message_from_row)
        .collect::<Result<_, _>>()?;
    Ok((messages, total))
}

/// Number of rows matching `filter`, ignoring paging.
pub(crate) async fn count_rows<'e>(
    executor: impl sqlx::Executor<'e, Database = Postgres>,
    filter: &MessageFilter<'_>,
) -> Result<i64, MemoryThreadError> {
    let mut qb = QueryBuilder::new(format!("SELECT COUNT(*) FROM {MESSAGES} WHERE "));
    push_filter(&mut qb, filter);
    Ok(qb.build_query_scalar::<i64>().fetch_one(executor).await?)
}

fn push_filter<'a>(qb: &mut QueryBuilder<'a, Postgres>, filter: &MessageFilter<'a>) {
    qb.push("thread_id = ANY(")
        .push_bind(filter.thread_ids)
        .push(")");
    if let Some(resource) = filter.resource_id {
        qb.push(r#" AND "resourceId" = "#).push_bind(resource);
    }
    if let Some(range) = filter.date_range {
        push_bound(
            qb,
            range.start,
            if range.start_exclusive { ">" } else { ">=" },
        );
        push_bound(qb, range.end, if range.end_exclusive { "<" } else { "<=" });
    }
}

fn push_bound<'a>(qb: &mut QueryBuilder<'a, Postgres>, bound: Option<&'a str>, op: &str) {
    if let Some(value) = bound {
        qb.push(format!(" AND {ORDER_KEY} {op} ("))
            .push_bind(value)
            .push("::timestamptz AT TIME ZONE 'UTC')");
    }
}

/// True when every key of `filter` equals the matching `content.metadata` entry.
pub(crate) fn matches_metadata(message: &MemoryMessage, filter: &Map<String, Value>) -> bool {
    let Some(metadata) = message.content.get("metadata").and_then(Value::as_object) else {
        return false;
    };
    filter.iter().all(|(key, value)| {
        metadata
            .get(key)
            .is_some_and(|actual| same_value(actual, value))
    })
}

/// Equality as JS `===` sees it: numbers compare by value, whatever their JSON encoding.
fn same_value(actual: &Value, expected: &Value) -> bool {
    match (actual.as_f64(), expected.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => actual == expected,
    }
}
