use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use super::{ItemBody, Page, StreamItem};
use crate::api_runs::{ApiRunError, RunStatus, Scope, status};
use crate::flow::store::codec;

pub const PAGE_BYTES: i64 = 4 * 1024 * 1024;

// A run with no stream rows yet has no head row; its head is 0, never 1.
const HEAD_SQL: &str = "SELECT COALESCE(max(next_seq) - 1, 0) FROM public.scarlett_api_run_stream_head WHERE run_id = $1";

// Every stream read is scoped: the run must belong to the caller's org and
// project, so a cursor from another project can never read these rows.
const ITEMS_SQL: &str = "WITH anchor AS (
    SELECT COALESCE((SELECT max(s.first_seq) FROM public.scarlett_api_run_stream s
                     WHERE s.run_id = $1 AND s.first_seq <= $4), 1) AS first
  ), page AS (
    SELECT s.first_seq, s.count, s.kind, s.execution, s.record_first, s.status, s.recorded_at,
           COALESCE(octet_length(r.body), 0) AS size
    FROM public.scarlett_api_run_stream s
    JOIN public.scarlett_api_runs own ON own.run_id = s.run_id
                                     AND own.org = $2 AND own.project_id = $3
    CROSS JOIN anchor a
    LEFT JOIN flow.record r ON r.run_id = s.run_id AND r.execution = s.execution
                           AND r.first_seq = s.record_first
    WHERE s.run_id = $1 AND s.first_seq >= a.first
    ORDER BY s.first_seq
    LIMIT $5
  ), sized AS (
    SELECT page.*,
           sum(size) OVER (ORDER BY first_seq) AS running,
           row_number() OVER (ORDER BY first_seq) AS n,
           count(*) OVER () AS fetched
    FROM page
  )
  SELECT z.first_seq, z.count, z.kind, z.execution, z.record_first, z.status, z.recorded_at, z.fetched, r.body
  FROM sized z
  LEFT JOIN flow.record r ON r.run_id = $1 AND r.execution = z.execution
                         AND r.first_seq = z.record_first
  WHERE z.n = 1 OR z.running <= $6
  ORDER BY z.first_seq";

pub struct Head {
    pub head: u64,
    pub status: RunStatus,
}

fn corrupt(reason: &str) -> ApiRunError {
    ApiRunError::Database(format!("run stream {reason}"))
}

fn to_seq(value: i64) -> Result<u64, ApiRunError> {
    u64::try_from(value).map_err(|_| corrupt("sequence out of range"))
}

pub async fn head(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Head, ApiRunError> {
    let found = crate::api_runs::get(pool, scope, run).await?;
    let head: i64 = sqlx::query_scalar(HEAD_SQL).bind(run).fetch_one(pool).await?;
    Ok(Head {
        head: to_seq(head)?,
        status: found.lifecycle,
    })
}

fn lifecycle(row: &PgRow, run: Uuid, seq: u64, at: DateTime<Utc>) -> Result<StreamItem, ApiRunError> {
    let flow: Option<String> = row.try_get("status")?;
    let flow = flow.ok_or_else(|| corrupt("lifecycle without status"))?;
    Ok(StreamItem {
        run,
        seq,
        recorded_at: at,
        body: ItemBody::Lifecycle {
            status: status::from_flow(&flow)?,
        },
    })
}

fn records(
    row: &PgRow,
    run: Uuid,
    first: u64,
    count: u64,
    after: u64,
    at: DateTime<Utc>,
    out: &mut Vec<StreamItem>,
    wanted: usize,
) -> Result<(), ApiRunError> {
    let bytes: Option<Vec<u8>> = row.try_get("body")?;
    let bytes = bytes.ok_or_else(|| corrupt("record batch missing"))?;
    let execution: Option<i32> = row.try_get("execution")?;
    let execution = execution.ok_or_else(|| corrupt("batch without execution"))?;
    let record_first: Option<i64> = row.try_get("record_first")?;
    let record_first = to_seq(record_first.ok_or_else(|| corrupt("batch without record position"))?)?;
    let decoded = codec::decode(&bytes)?;
    if u64::try_from(decoded.len()).map_err(|_| corrupt("batch length"))? != count {
        return Err(corrupt("batch length differs from its count"));
    }
    let skip = after.saturating_add(1).saturating_sub(first);
    let skip = usize::try_from(skip).map_err(|_| corrupt("batch offset"))?;
    for (offset, record) in decoded.into_iter().enumerate().skip(skip) {
        if out.len() >= wanted {
            break;
        }
        let step = u64::try_from(offset).map_err(|_| corrupt("batch offset"))?;
        let body: Value = serde_json::from_str(&record.body)
            .map_err(|_| corrupt("record body is not JSON"))?;
        out.push(StreamItem {
            run,
            seq: first + step,
            recorded_at: at,
            body: ItemBody::Record {
                execution,
                seq: record_first + step,
                origin: record.origin,
                body,
            },
        });
    }
    Ok(())
}

pub async fn items(
    pool: &PgPool,
    scope: &Scope,
    run: Uuid,
    after: u64,
    limit: usize,
) -> Result<(Vec<StreamItem>, bool), ApiRunError> {
    let wanted = limit + 1;
    let wanted_seq = i64::try_from(after.saturating_add(1)).map_err(|_| corrupt("cursor"))?;
    let batches = i64::try_from(wanted).map_err(|_| corrupt("limit"))?;
    let rows = sqlx::query(ITEMS_SQL)
        .bind(run)
        .bind(scope.org())
        .bind(scope.project())
        .bind(wanted_seq)
        .bind(batches)
        .bind(PAGE_BYTES)
        .fetch_all(pool)
        .await?;
    let mut out: Vec<StreamItem> = Vec::with_capacity(wanted.min(256));
    let mut truncated = false;
    for row in &rows {
        let first = to_seq(row.try_get("first_seq")?)?;
        let count: i32 = row.try_get("count")?;
        let count = u64::try_from(count).map_err(|_| corrupt("count"))?;
        let at: DateTime<Utc> = row.try_get("recorded_at")?;
        let fetched: i64 = row.try_get("fetched")?;
        truncated = usize::try_from(fetched).map_err(|_| corrupt("fetched"))? > rows.len();
        let kind: String = row.try_get("kind")?;
        match kind.as_str() {
            "lifecycle" => {
                if first > after {
                    out.push(lifecycle(row, run, first, at)?);
                }
            }
            "records" => records(row, run, first, count, after, at, &mut out, wanted)?,
            _ => return Err(corrupt("unknown item kind")),
        }
        if out.len() >= wanted {
            break;
        }
    }
    let more = out.len() > limit || (truncated && out.len() <= limit);
    out.truncate(limit);
    Ok((out, more))
}

pub fn page_of(head: Head, items: Vec<StreamItem>, has_more: bool) -> Page {
    Page {
        items,
        head: head.head,
        status: head.status,
        has_more,
    }
}
