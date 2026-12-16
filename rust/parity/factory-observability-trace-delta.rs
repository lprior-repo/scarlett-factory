//! Delta polling for the native trace list, mirroring `listTracesDelta` in
//! @mastra/pg. One statement takes the snapshot: candidate root changes from
//! `scarlett_span_changes` strictly above the delivered cursor tuple and
//! strictly below `pg_snapshot_xmin(pg_current_snapshot())`, the newest
//! visible change per trace survives an anti-join (no horizon on the newer
//! side), and each trace's live root winner is ranked by that change's
//! cursor_id before owner scope and the list filters run. The response
//! carries only live rows — no tombstones — and the cursor points at the
//! last delivered change, never at the lookahead row.
#![deny(clippy::unwrap_used, clippy::expect_used)]

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::HashMap;

/// Pinned delta defaults: core normalizes a missing limit to 10 and
/// deltaLimitSchema bounds it to 1..=100.
const DELTA_DEFAULT_LIMIT: i64 = 10;
const DELTA_MIN_LIMIT: i64 = 1;
const DELTA_MAX_LIMIT: i64 = 100;
/// Pinned OBSERVABILITY_INVALID_DELTA_CURSOR text for malformed cursors.
const INVALID_DELTA_CURSOR: &str = "Invalid observability delta cursor";
/// Equality filter keys shared with the page-mode list route.
const FILTER_KEYS: [&str; 12] = [
    "traceId",
    "entityType",
    "entityId",
    "entityName",
    "name",
    "serviceName",
    "environment",
    "threadId",
    "runId",
    "resourceId",
    "sessionId",
    "spanType",
];
/// Query params delta mode rejects, with the pinned refinement messages.
const DELTA_REJECTIONS: [(&str, &str); 4] = [
    ("page", "`page` is not allowed when `mode=delta`"),
    ("perPage", "`perPage` is not allowed when `mode=delta`"),
    ("field", "`field` is not allowed when `mode=delta`"),
    ("direction", "`direction` is not allowed when `mode=delta`"),
];

struct DeltaParams {
    after: Option<(i64, i64)>,
    limit: i64,
    filters: Value,
    status: Option<String>,
    started: Option<super::super::observability_range::Range>,
    ended: Option<super::super::observability_range::Range>,
}

fn field_issue(field: &str, message: &str) -> Value {
    json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]})
}

/// Digits-only decimal bounded by the PostgreSQL bigint ceiling, matching the
/// pinned `^\d+$` plus PG_BIGINT_MAX validation.
fn parse_pg_integer(raw: &str) -> Result<i64, ()> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    raw.parse::<i64>().map_err(|_| ())
}

fn parse_cursor(raw: &str) -> Result<(i64, i64), ()> {
    let mut parts = raw.split(':');
    let (Some(xact), Some(cursor), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(());
    };
    Ok((parse_pg_integer(xact)?, parse_pg_integer(cursor)?))
}

fn parse_limit(q: &HashMap<String, String>) -> Result<i64, (StatusCode, Value)> {
    let Some(raw) = q.get("limit") else {
        return Ok(DELTA_DEFAULT_LIMIT);
    };
    let value = raw.parse::<i64>().map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            field_issue("limit", "Invalid input: expected number, received NaN"),
        )
    })?;
    if value < DELTA_MIN_LIMIT {
        return Err((
            StatusCode::BAD_REQUEST,
            field_issue("limit", "Too small: expected number to be >=1"),
        ));
    }
    if value > DELTA_MAX_LIMIT {
        return Err((
            StatusCode::BAD_REQUEST,
            field_issue("limit", "Too big: expected number to be <=100"),
        ));
    }
    Ok(value)
}

fn parse_params(q: &HashMap<String, String>) -> Result<DeltaParams, (StatusCode, Value)> {
    let issues: Vec<_> = DELTA_REJECTIONS
        .into_iter()
        .filter(|(key, _)| q.contains_key(*key))
        .map(|(field, message)| json!({"field":field,"message":message}))
        .collect();
    if !issues.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":issues}),
        ));
    }
    let limit = parse_limit(q)?;
    let after = q
        .get("after")
        .map(|raw| parse_cursor(raw))
        .transpose()
        .map_err(|_| {
            (
                StatusCode::BAD_REQUEST,
                json!({"error":INVALID_DELTA_CURSOR}),
            )
        })?;
    let start_field = if q.contains_key("startedAt") {
        "startedAt"
    } else {
        "dateRange"
    };
    let range =
        |key: &str| super::super::observability_range::parse(key, q.get(key).map(String::as_str));
    let (started, ended) = match (range(start_field), range("endedAt")) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(issue), _) | (_, Err(issue)) => return Err((StatusCode::BAD_REQUEST, issue)),
    };
    let filters = FILTER_KEYS
        .into_iter()
        .fold(serde_json::Map::new(), |mut acc, key| {
            if let Some(value) = q.get(key) {
                acc.insert(key.to_owned(), json!(value));
            }
            acc
        });
    Ok(DeltaParams {
        after,
        limit,
        filters: Value::Object(filters),
        status: q.get("status").cloned(),
        started,
        ended,
    })
}

/// Single-statement delta poll. The horizon, candidates, per-trace anti-join,
/// live-root ranking, owner scope, and every list filter resolve inside one
/// snapshot; only the bounded LIMIT+1 page crosses back to Rust.
fn delta_sql() -> String {
    let fields = super::FIELDS;
    let scope = super::SCOPE;
    format!(
        r#"WITH horizon AS (
    SELECT pg_snapshot_xmin(pg_current_snapshot()) AS xid
),
cand AS (
    SELECT c.trace_id, c.xact_id, c.cursor_id
    FROM public.scarlett_span_changes c
    CROSS JOIN horizon h
    WHERE (c.xact_id, c.cursor_id) > ($1::text::xid8, $2::bigint)
      AND c.xact_id < h.xid
      AND NOT EXISTS (
          SELECT 1 FROM public.scarlett_span_changes newer
          WHERE newer.trace_id = c.trace_id
            AND (newer.xact_id, newer.cursor_id) > (c.xact_id, c.cursor_id)
      )
),
page AS (
    SELECT {fields} AS item, c.xact_id, c.cursor_id
    FROM cand c
    CROSS JOIN LATERAL (
        SELECT root.*
        FROM public.mastra_ai_spans root
        CROSS JOIN LATERAL (
            SELECT event.cursor_id
            FROM public.scarlett_span_changes event
            WHERE event.trace_id = root."traceId" AND event.span_id = root."spanId"
            ORDER BY event.cursor_id DESC LIMIT 1
        ) marker
        WHERE root."traceId" = c.trace_id AND root."parentSpanId" IS NULL
        ORDER BY marker.cursor_id DESC LIMIT 1
    ) s
    WHERE {scope}
      AND to_jsonb(s) @> $3::jsonb
      AND ($4::text IS NULL OR CASE WHEN s.error IS NOT NULL THEN 'error' WHEN s."endedAt" IS NULL THEN 'running' ELSE 'success' END = $4)
      AND ($5::tstzrange IS NULL OR $5 @> (s."startedAt" AT TIME ZONE 'UTC'))
      AND ($6::tstzrange IS NULL OR $6 @> (s."endedAt" AT TIME ZONE 'UTC'))
    ORDER BY c.xact_id ASC, c.cursor_id ASC
    LIMIT $7
)
SELECT COALESCE(jsonb_agg(jsonb_build_object('item', p.item, 'xact', p.xact_id::text, 'cursor', p.cursor_id::text)
           ORDER BY p.xact_id, p.cursor_id), '[]'::jsonb) AS payload,
       (SELECT h.xid::text FROM horizon h) AS horizon
FROM page p"#
    )
}

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

async fn read_horizon(pool: &PgPool) -> Result<String, String> {
    let raw: String =
        sqlx::query_scalar("SELECT pg_snapshot_xmin(pg_current_snapshot())::text AS horizon")
            .fetch_one(pool)
            .await
            .map_err(db)?;
    parse_pg_integer(&raw).map_err(|_| INVALID_DELTA_CURSOR.to_owned())?;
    Ok(raw)
}

fn delta_body(payload: Value, limit: i64, has_more: bool, delta_cursor: &str) -> Value {
    json!({
        "spans": payload,
        "delta": {"limit": limit, "hasMore": has_more},
        "deltaCursor": delta_cursor,
    })
}

/// No cursor yet: establish the baseline at the current snapshot horizon.
async fn bootstrap(pool: &PgPool, limit: i64) -> Result<(StatusCode, Value), String> {
    let horizon = read_horizon(pool).await?;
    Ok((
        StatusCode::OK,
        delta_body(json!([]), limit, false, &format!("{horizon}:0")),
    ))
}

async fn poll(
    pool: &PgPool,
    params: &DeltaParams,
    after: (i64, i64),
    light: bool,
) -> Result<(StatusCode, Value), String> {
    let limit_plus_one = params
        .limit
        .checked_add(1)
        .ok_or_else(|| "delta limit overflow".to_owned())?;
    let limit_usize =
        usize::try_from(params.limit).map_err(|_| "delta limit overflow".to_owned())?;
    let (payload, horizon): (Value, String) = sqlx::query_as::<_, (Value, String)>(&delta_sql())
        .bind(after.0.to_string())
        .bind(after.1)
        .bind(&params.filters)
        .bind(params.status.as_deref())
        .bind(params.started.as_ref())
        .bind(params.ended.as_ref())
        .bind(limit_plus_one)
        .fetch_one(pool)
        .await
        .map_err(db)?;
    let rows = match payload {
        Value::Array(rows) => rows,
        _ => return Err("invalid delta payload".to_owned()),
    };
    let has_more = rows.len() > limit_usize;
    let delivered: Vec<Value> = rows.into_iter().take(limit_usize).collect();
    let delta_cursor = match delivered.last() {
        Some(row) => {
            let xact = row
                .get("xact")
                .and_then(Value::as_str)
                .ok_or_else(|| "invalid delta payload".to_owned())?;
            let cursor = row
                .get("cursor")
                .and_then(Value::as_str)
                .ok_or_else(|| "invalid delta payload".to_owned())?;
            format!("{xact}:{cursor}")
        }
        None => format!("{horizon}:0"),
    };
    let spans: Vec<Value> = delivered
        .into_iter()
        .map(|row| {
            let Value::Object(mut row) = row else {
                return Err("invalid delta payload".to_owned());
            };
            row.shift_remove("item")
                .map(|item| super::span(item, light))
                .ok_or_else(|| "invalid delta payload".to_owned())
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((
        StatusCode::OK,
        delta_body(json!(spans), params.limit, has_more, &delta_cursor),
    ))
}

/// Delta-mode trace listing for both full and light routes. `query` is the
/// raw query string; the dispatcher only reaches here with mode=delta.
pub(super) async fn read(
    pool: &PgPool,
    query: &str,
    light: bool,
) -> Result<(StatusCode, Value), String> {
    let q: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let params = match parse_params(&q) {
        Ok(params) => params,
        Err((status, body)) => return Ok((status, body)),
    };
    match params.after {
        None => bootstrap(pool, params.limit).await,
        Some(after) => poll(pool, &params, after, light).await,
    }
}
