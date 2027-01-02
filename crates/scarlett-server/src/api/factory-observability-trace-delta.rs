//! Delta polling for the native trace list, mirroring `listTracesDelta` in
//! @scarlett/pg. One statement takes the snapshot and enforces these SQL
//! invariants:
//!
//! - The tuple index identifies traces with at least one committed marker
//!   strictly after the supplied cursor and below the snapshot horizon.
//! - The most recently written live root wins before owner scope and filters.
//!   XIDs need not have been allocated in write order. A pending newer write
//!   never lets an older marker carry the live payload through the gate.
//! - A removed root can expose a surviving root if its previous write outranked
//!   the survivor. Deliver at the largest tuple among the surviving write and
//!   relevant removals, even if a later irrelevant removal committed first or
//!   last. The resulting tuple must still pass both cursor and horizon gates.
//! - No tombstones: traces without a live root yield nothing. The cursor is
//!   the last delivered tuple or, if empty, the same snapshot's `(xmin, 0)`.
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

pub(in crate::units) fn parse_cursor(raw: &str) -> Result<(i64, i64), ()> {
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

/// The candidate window only prunes traces. Canonical root and effective
/// delivery tuple must consider markers outside that window in the same snapshot.
pub(in crate::units) fn root_changes_ctes(scope: &super::ObservabilityScope) -> String {
    let project = super::ObservabilityScope::project_id(scope);
    let org = scope.organization_id().replace('\'', "''");
    let tenant = format!("c.organization_id = '{org}' AND c.project_id = '{project}'::uuid");
    format!(
        r#"WITH horizon AS (
    SELECT pg_snapshot_xmin(pg_current_snapshot()) AS xid
),
candidates AS (
    SELECT DISTINCT c.trace_id
    FROM public.scarlett_span_changes c
    JOIN public.scarlett_ai_spans candidate
      ON candidate."traceId" = c.trace_id AND candidate."spanId" = c.span_id
       AND candidate.project_id = c.project_id
       AND c.organization_id = COALESCE(candidate."organizationId",'local')
       AND candidate.project_id = '{project}'::uuid
    CROSS JOIN horizon h
    WHERE {tenant}
      AND c.xact_id < h.xid
      AND (c.xact_id, c.cursor_id) > ($1::text::xid8, $2::bigint)
),
eff AS (
    SELECT s."traceId", s."spanId", delivery.xact_id AS eff_xact, delivery.cursor_id AS eff_cursor
    FROM candidates c
    CROSS JOIN LATERAL (
        SELECT root."traceId", root."spanId", marker.xact_id AS root_xact, marker.cursor_id AS root_cursor
        FROM public.scarlett_ai_spans root
        CROSS JOIN LATERAL (
            SELECT event.xact_id, event.cursor_id
            FROM public.scarlett_span_changes event
            WHERE event.trace_id = root."traceId" AND event.span_id = root."spanId"
              AND event.organization_id = COALESCE(root."organizationId",'local')
              AND event.project_id = root.project_id
            ORDER BY event.cursor_id DESC LIMIT 1
        ) marker
        WHERE root."traceId" = c.trace_id AND root."parentSpanId" IS NULL
          AND root.project_id = '{project}'::uuid
          AND COALESCE(root."organizationId",'local') = '{org}'
        ORDER BY marker.cursor_id DESC, root."spanId" LIMIT 1
    ) s
    CROSS JOIN LATERAL (
        SELECT m.xact_id, m.cursor_id
        FROM (
            SELECT s.root_xact AS xact_id, s.root_cursor AS cursor_id
            UNION ALL
            SELECT lost.xact_id, lost.cursor_id
            FROM public.scarlett_span_changes lost
            CROSS JOIN LATERAL (
                SELECT prev.cursor_id, prev.removed
                FROM public.scarlett_span_changes prev
                WHERE prev.trace_id = lost.trace_id AND prev.span_id = lost.span_id
                  AND prev.organization_id = lost.organization_id
                  AND prev.project_id = lost.project_id
                  AND prev.cursor_id < lost.cursor_id
                ORDER BY prev.cursor_id DESC LIMIT 1
            ) prior
            WHERE lost.trace_id = c.trace_id AND lost.cursor_id > s.root_cursor
              AND lost.organization_id = '{org}'
              AND lost.project_id = '{project}'::uuid
              AND prior.cursor_id > s.root_cursor AND NOT prior.removed
              AND NOT EXISTS (
                  SELECT 1 FROM public.scarlett_span_changes newer
                  WHERE newer.trace_id = lost.trace_id AND newer.span_id = lost.span_id
                    AND newer.organization_id = lost.organization_id
                    AND newer.project_id = lost.project_id
                    AND newer.cursor_id > lost.cursor_id
              )
              -- Existing v1 markers have no removed flag. The latest marker
              -- for a key no longer present as a live root was a removal.
              AND NOT EXISTS (
                  SELECT 1 FROM public.scarlett_ai_spans live
                  WHERE live."traceId" = lost.trace_id AND live."spanId" = lost.span_id
                    AND live."parentSpanId" IS NULL
                    AND lost.organization_id = COALESCE(live."organizationId",'local')
                    AND lost.project_id = live.project_id
              )
        ) m
        ORDER BY m.xact_id DESC, m.cursor_id DESC LIMIT 1
    ) delivery
    CROSS JOIN horizon h
    WHERE delivery.xact_id < h.xid
      AND (delivery.xact_id, delivery.cursor_id) > ($1::text::xid8, $2::bigint)
)
"#
    )
}

fn delta_sql(scope: &super::ObservabilityScope) -> String {
    let changes = root_changes_ctes(scope);
    let fields = super::FIELDS;
    let org = scope.organization_id().replace('\'', "''");
    let project = scope.project_id();
    let scope = scope.span_predicate("s.");
    format!(
        r#"{changes},
page AS (
    SELECT {fields} AS item, e.eff_xact AS xact_id, e.eff_cursor AS cursor_id
    FROM eff e
    JOIN public.scarlett_ai_spans s
      ON s."traceId" = e."traceId" AND s."spanId" = e."spanId"
     AND s.project_id = '{project}'::uuid
     AND COALESCE(s."organizationId",'local') = '{org}'
    WHERE {scope}
      AND ({fields}) @> $3::jsonb
      AND ($4::text IS NULL OR CASE WHEN s.error IS NOT NULL THEN 'error' WHEN s."endedAt" IS NULL THEN 'running' ELSE 'success' END = $4)
      AND ($5::tstzrange IS NULL OR $5 @> (s."startedAt" AT TIME ZONE 'UTC'))
      AND ($6::tstzrange IS NULL OR $6 @> (s."endedAt" AT TIME ZONE 'UTC'))
    ORDER BY e.eff_xact ASC, e.eff_cursor ASC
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
    scope: &super::ObservabilityScope,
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
    let mut tx = pool.begin().await.map_err(db)?;
    sqlx::query(super::super::observability_events::SIGNAL_STATEMENT_TIMEOUT)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let result = sqlx::query_as::<_, (Value, String)>(&delta_sql(scope))
        .bind(after.0.to_string())
        .bind(after.1)
        .bind(&params.filters)
        .bind(params.status.as_deref())
        .bind(params.started.as_ref())
        .bind(params.ended.as_ref())
        .bind(limit_plus_one)
        .fetch_one(&mut *tx)
        .await;
    let finalized = tx.rollback().await;
    let (payload, horizon) = result.map_err(db)?;
    finalized.map_err(db)?;
    let rows = match payload {
        Value::Array(rows) => rows,
        _ => return Err("invalid delta payload".to_owned()),
    };
    let delivered_count = rows.len().min(limit_usize);
    let has_more = rows.len() > limit_usize;
    let delta_cursor = match rows.get(delivered_count.saturating_sub(1)) {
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
    let mut spans = Vec::with_capacity(delivered_count);
    for row in rows.into_iter().take(delivered_count) {
        let Value::Object(mut row) = row else {
            return Err("invalid delta payload".to_owned());
        };
        let item = row
            .shift_remove("item")
            .ok_or_else(|| "invalid delta payload".to_owned())?;
        let projection = if light {
            super::SpanProjection::LightList
        } else {
            super::SpanProjection::FullTrace
        };
        spans.push(super::span(item, projection));
    }
    Ok((
        StatusCode::OK,
        delta_body(json!(spans), params.limit, has_more, &delta_cursor),
    ))
}

/// Delta-mode trace listing for both full and light routes. `query` is the
/// raw query string; the dispatcher only reaches here with mode=delta.
pub(super) async fn read(
    pool: &PgPool,
    scope: &super::ObservabilityScope,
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
        Some(after) => poll(pool, scope, &params, after, light).await,
    }
}
