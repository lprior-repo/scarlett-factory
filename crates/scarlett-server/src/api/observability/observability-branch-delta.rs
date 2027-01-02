use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::HashMap;

const DELTA_DEFAULT_LIMIT: i64 = 10;
const DELTA_MIN_LIMIT: i64 = 1;
const DELTA_MAX_LIMIT: i64 = 100;
const INVALID_DELTA_CURSOR: &str = "Invalid observability delta cursor";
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
const DELTA_REJECTIONS: [(&str, &str); 4] = [
    ("page", "`page` is not allowed when `mode=delta`"),
    ("perPage", "`perPage` is not allowed when `mode=delta`"),
    ("field", "`field` is not allowed when `mode=delta`"),
    ("direction", "`direction` is not allowed when `mode=delta`"),
];
const BRANCH_TYPES: &str = "'agent_run','workflow_run','processor_run','scorer_run','rag_ingestion','tool_call','mcp_tool_call','mcp_server_request','provider_tool_call'";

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

fn parse_pg_integer(raw: &str) -> Result<i64, ()> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    raw.parse::<i64>().map_err(|_| ())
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
        .map(|raw| super::delta::parse_cursor(raw))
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

fn delta_sql(scope: &super::ObservabilityScope) -> String {
    let fields = super::FIELDS;
    let changes = scope.change_predicate("c.");
    let org = scope.organization_id().replace('\'', "''");
    let project = scope.project_id();
    let scope = scope.span_predicate("s.");
    format!(
        r#"WITH horizon AS (
    SELECT pg_snapshot_xmin(pg_current_snapshot()) AS xid
),
candidates AS (
    SELECT c.trace_id, c.span_id, c.xact_id, c.cursor_id
    FROM public.scarlett_branch_changes c CROSS JOIN horizon h
    WHERE {changes}
      AND c.xact_id < h.xid
      AND (c.xact_id, c.cursor_id) > ($1::text::xid8, $2::bigint)
),
latest AS (
    SELECT DISTINCT ON (c.trace_id, c.span_id) c.trace_id, c.span_id, c.xact_id, c.cursor_id
    FROM candidates c
    ORDER BY c.trace_id, c.span_id, c.cursor_id DESC
),
page AS (
    SELECT {fields} AS item, l.xact_id, l.cursor_id
    FROM latest l
    JOIN public.scarlett_ai_spans s
      ON s."traceId" = l.trace_id AND s."spanId" = l.span_id
     AND s.project_id = '{project}'::uuid
     AND COALESCE(s."organizationId",'local') = '{org}'
    CROSS JOIN horizon h
    WHERE l.xact_id < h.xid
      AND s."spanType" IN ({branch_types})
      AND {scope}
      AND ({fields}) @> $3::jsonb
      AND ($4::text IS NULL OR CASE WHEN s.error IS NOT NULL AND s.error <> 'null'::jsonb THEN 'error' WHEN s."endedAt" IS NULL THEN 'running' ELSE 'success' END = $4)
      AND ($5::tstzrange IS NULL OR $5 @> (s."startedAt" AT TIME ZONE 'UTC'))
      AND ($6::tstzrange IS NULL OR $6 @> (s."endedAt" AT TIME ZONE 'UTC'))
    ORDER BY l.xact_id ASC, l.cursor_id ASC
    LIMIT $7
)
SELECT COALESCE(jsonb_agg(jsonb_build_object('item', p.item, 'xact', p.xact_id::text, 'cursor', p.cursor_id::text)
           ORDER BY p.xact_id, p.cursor_id), '[]'::jsonb) AS payload,
       (SELECT h.xid::text FROM horizon h) AS horizon
FROM page p"#,
        branch_types = BRANCH_TYPES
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
        "branches": payload,
        "delta": {"limit": limit, "hasMore": has_more},
        "deltaCursor": delta_cursor,
    })
}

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
    let mut branches = Vec::with_capacity(delivered_count);
    for row in rows.into_iter().take(delivered_count) {
        let Value::Object(mut row) = row else {
            return Err("invalid delta payload".to_owned());
        };
        let item = row
            .shift_remove("item")
            .ok_or_else(|| "invalid delta payload".to_owned())?;
        branches.push(super::span(item, super::SpanProjection::FullSpan));
    }
    Ok((
        StatusCode::OK,
        delta_body(json!(branches), params.limit, has_more, &delta_cursor),
    ))
}

pub(in crate::units) async fn read(
    pool: &PgPool,
    scope: &super::ObservabilityScope,
    query: &str,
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
        Some(after) => poll(pool, scope, &params, after).await,
    }
}
