use super::observability_scope::ObservabilityScope;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

#[path = "factory-observability-branch-delta.rs"]
pub(super) mod branch_delta;
#[path = "factory-observability-trace-delta.rs"]
pub(super) mod delta;

#[cfg(test)]
#[path = "factory-observability-trace-delta-tests.rs"]
pub(super) mod delta_tests;

pub(super) async fn read_delta(
    pool: &PgPool,
    scope: &ObservabilityScope,
    query: &str,
    light: bool,
) -> Result<(StatusCode, Value), String> {
    delta::read(pool, scope, query, light).await
}

pub(super) fn completed_roots(scope: &ObservabilityScope) -> String {
    let project = scope.span_predicate("c.");
    let root_project = scope.span_predicate("root.");
    format!(
        r#"c."parentSpanId" IS NULL
      AND {project}
      AND c."endedAt" IS NOT NULL
      AND c."spanId" = (
          SELECT root."spanId" FROM public.scarlett_ai_spans root
          LEFT JOIN LATERAL (
              SELECT event.cursor_id FROM public.scarlett_span_changes event
              WHERE event.trace_id = root."traceId" AND event.span_id = root."spanId"
                AND event.organization_id = COALESCE(root."organizationId",'local')
                AND event.project_id = root.project_id
              ORDER BY event.cursor_id DESC LIMIT 1
          ) marker ON true
          WHERE root."traceId" = c."traceId" AND root."parentSpanId" IS NULL AND {root_project}
            AND COALESCE(root."organizationId",'local') = COALESCE(c."organizationId",'local')
            AND root.project_id = c.project_id
          ORDER BY marker.cursor_id DESC NULLS LAST, root."spanId" LIMIT 1
      )"#
    )
}

pub(super) fn completed_current_roots_where(scope: &ObservabilityScope) -> String {
    format!(
        "{}\n      AND c.\"startedAt\" >= ($1::timestamptz AT TIME ZONE 'UTC')\n      AND c.\"startedAt\" < ($2::timestamptz AT TIME ZONE 'UTC')",
        completed_roots(scope)
    )
}
const FIELDS: &str = r#"to_jsonb(s) - 'createdAtZ' - 'updatedAtZ' - 'startedAtZ' - 'endedAtZ' || jsonb_build_object('createdAt',(s."createdAt" AT TIME ZONE 'UTC'),'updatedAt',(s."updatedAt" AT TIME ZONE 'UTC'),'startedAt',(s."startedAt" AT TIME ZONE 'UTC'),'endedAt',(s."endedAt" AT TIME ZONE 'UTC'))"#;

/// Native PostgreSQL-backed trace read routes. `path` is the decoded URI path;
/// all user values are passed as PostgreSQL bind parameters.
pub(super) async fn read(
    client: &PgPool,
    scope: &ObservabilityScope,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), String> {
    let q: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let parts: Vec<_> = path.trim_matches('/').split('/').collect();
    if parts.as_slice() == ["api", "observability", "branches"]
        && q.get("mode").is_some_and(|m| m == "delta")
    {
        return branch_delta::read(client, scope, query).await;
    }
    match parts.as_slice() {
        ["api", "observability", "traces", "light"] => list_traces(client, scope, &q, true).await,
        ["api", "observability", "traces", trace_id] => {
            get_trace(client, scope, trace_id, false).await
        }
        ["api", "observability", "traces", trace_id, "light"] => {
            get_trace(client, scope, trace_id, true).await
        }
        ["api", "observability", "traces", trace_id, "spans", span_id] => {
            get_span(client, scope, trace_id, span_id).await
        }
        [
            "api",
            "observability",
            "traces",
            trace_id,
            "branches",
            span_id,
        ] => get_branch(client, scope, trace_id, span_id, q.get("depth")).await,
        ["api", "observability", "traces", trace_id, "trajectory"] => {
            trajectory(client, scope, trace_id).await
        }
        ["api", "observability", "traces"] => list_traces(client, scope, &q, false).await,
        ["api", "observability", "branches"] => list_branches(client, scope, &q).await,
        _ => Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"}))),
    }
}

async fn get_trace(
    c: &PgPool,
    scope: &ObservabilityScope,
    id: &str,
    light: bool,
) -> Result<(StatusCode, Value), String> {
    let owner = scope.span_predicate("s.");
    let rows = sqlx::query_scalar::<_, Value>(&format!("SELECT {FIELDS} AS span FROM scarlett_ai_spans s WHERE \"traceId\"=$1 AND {owner} ORDER BY \"startedAt\",\"spanId\""))
        .bind(id).fetch_all(c).await.map_err(db)?;
    if rows.is_empty() {
        return Ok((
            StatusCode::NOT_FOUND,
            json!({"error":format!("Trace with ID '{id}' not found")}),
        ));
    }
    let projection = if light {
        SpanProjection::LightDetail
    } else {
        SpanProjection::FullTrace
    };
    let spans: Vec<Value> = rows.into_iter().map(|r| span(r, projection)).collect();
    Ok((StatusCode::OK, json!({"traceId":id,"spans":spans})))
}
async fn get_span(
    c: &PgPool,
    scope: &ObservabilityScope,
    t: &str,
    s: &str,
) -> Result<(StatusCode, Value), String> {
    let owner = scope.span_predicate("s.");
    let row = sqlx::query_scalar::<_, Value>(&format!("SELECT {FIELDS} AS span FROM scarlett_ai_spans s WHERE \"traceId\"=$1 AND \"spanId\"=$2 AND {owner}"))
        .bind(t).bind(s).fetch_optional(c).await.map_err(db)?;
    match row {
        Some(r) => Ok((
            StatusCode::OK,
            json!({"span": span(r, SpanProjection::FullSpan)}),
        )),
        None => Ok((StatusCode::NOT_FOUND, json!({"error":"Span not found"}))),
    }
}
fn branch_depth(raw: Option<&str>) -> Result<Option<u64>, &'static [&'static str]> {
    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
    const NONNEGATIVE: &str = "Too small: expected number to be >=0";
    let Some(raw) = raw else {
        return Ok(None);
    };
    let number = super::factory_js_text::js_number(Some(raw));
    if number.is_nan() {
        return Err(&["Invalid input: expected number, received NaN"]);
    }
    if number == f64::INFINITY {
        return Err(&["Invalid input: expected number, received Infinity"]);
    }
    if number == f64::NEG_INFINITY {
        return Err(&["Invalid input: expected number, received -Infinity"]);
    }
    if number.fract() != 0.0 {
        return Err(&["Invalid input: expected int, received number"]);
    }
    if number > MAX_SAFE_INTEGER {
        return Err(&["Too big: expected int to be <=9007199254740991"]);
    }
    if number < -MAX_SAFE_INTEGER {
        return Err(&[
            "Too small: expected int to be >=-9007199254740991",
            NONNEGATIVE,
        ]);
    }
    if number < 0.0 {
        return Err(&[NONNEGATIVE]);
    }
    Ok(Some(number as u64))
}

async fn get_branch(
    c: &PgPool,
    scope: &ObservabilityScope,
    t: &str,
    anchor: &str,
    depth: Option<&String>,
) -> Result<(StatusCode, Value), String> {
    let max = match branch_depth(depth.map(String::as_str)) {
        Ok(max) => max,
        Err(messages) => {
            let issues: Vec<_> = messages
                .iter()
                .map(|message| json!({"field": "depth", "message": message}))
                .collect();
            return Ok((
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid query parameters", "issues": issues}),
            ));
        }
    };
    let owner = scope.span_predicate("s.");
    let all = sqlx::query_scalar::<_, Value>(&format!("SELECT {FIELDS} AS span FROM scarlett_ai_spans s WHERE \"traceId\"=$1 AND {owner} ORDER BY \"startedAt\",\"spanId\""))
        .bind(t).fetch_all(c).await.map_err(db)?;
    let spans: Vec<Value> = all
        .into_iter()
        .map(|v| span(v, SpanProjection::FullSpan))
        .collect();
    if !spans.iter().any(|s| s["spanId"] == anchor) {
        return Ok((
            StatusCode::NOT_FOUND,
            json!({"error":format!("Branch not found for span '{anchor}' in trace '{t}'")}),
        ));
    }
    let mut result = vec![];
    let mut visited = HashSet::new();
    visited.insert(anchor.to_owned());
    let mut frontier = vec![anchor.to_owned()];
    let mut level = 0;
    loop {
        for id in &frontier {
            if let Some(s) = spans.iter().find(|s| s["spanId"] == id.as_str()) {
                result.push(s.clone());
            }
        }
        if max.is_some_and(|m| level >= m) {
            break;
        }
        let next: Vec<String> = spans
            .iter()
            .filter_map(|s| {
                let p = s["parentSpanId"].as_str()?;
                let id = s["spanId"].as_str()?;
                (frontier.iter().any(|f| f == p) && visited.insert(id.to_owned()))
                    .then(|| id.to_owned())
            })
            .collect();
        if next.is_empty() {
            break;
        }
        frontier = next;
        level += 1;
    }
    if result.len() > 1 {
        result[1..].sort_by(|a, b| a["startedAt"].as_str().cmp(&b["startedAt"].as_str()));
    }
    Ok((StatusCode::OK, json!({"traceId":t,"spans":result})))
}
#[path = "factory-observability-trajectory.rs"]
mod trajectory;

async fn trajectory(
    c: &PgPool,
    scope: &ObservabilityScope,
    t: &str,
) -> Result<(StatusCode, Value), String> {
    let (status, trace) = get_trace(c, scope, t, false).await?;
    if status != StatusCode::OK {
        return Ok((status, trace));
    }
    let spans = trace["spans"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    Ok((status, trajectory::extract_trajectory(spans)))
}

async fn list_traces(
    c: &PgPool,
    scope: &ObservabilityScope,
    q: &HashMap<String, String>,
    light: bool,
) -> Result<(StatusCode, Value), String> {
    list(c, scope, q, light, false).await
}
async fn list_branches(
    c: &PgPool,
    scope: &ObservabilityScope,
    q: &HashMap<String, String>,
) -> Result<(StatusCode, Value), String> {
    list(c, scope, q, false, true).await
}
async fn list(
    c: &PgPool,
    scope: &ObservabilityScope,
    q: &HashMap<String, String>,
    light: bool,
    branches: bool,
) -> Result<(StatusCode, Value), String> {
    let start_field = if q.contains_key("startedAt") {
        "startedAt"
    } else {
        "dateRange"
    };
    let range = |key: &str| super::observability_range::parse(key, q.get(key).map(String::as_str));
    let (started, ended) = match (range(start_field), range("endedAt")) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(issue), _) | (_, Err(issue)) => return Ok((StatusCode::BAD_REQUEST, issue)),
    };
    let per_page = q
        .get("perPage")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(10);
    let page = q
        .get("page")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    let Some(offset) = page.checked_mul(per_page) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid pagination"}),
        ));
    };
    let order_field = q.get("field").map(String::as_str).unwrap_or("startedAt");
    let order_direction = q.get("direction").map(String::as_str).unwrap_or("DESC");
    if !matches!(order_field, "startedAt" | "endedAt") {
        return Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"field","message":format!("Invalid option: expected one of \"startedAt\" | \"endedAt\"")}] }),
        ));
    }
    if !matches!(order_direction, "ASC" | "DESC") {
        return Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":[{"field":"direction","message":format!("Invalid option: expected one of \"ASC\" | \"DESC\"")}] }),
        ));
    }
    let nulls = if order_field == "endedAt" {
        if order_direction == "ASC" {
            " NULLS LAST"
        } else {
            " NULLS FIRST"
        }
    } else {
        ""
    };
    let order_by =
        format!(r#"ORDER BY "{order_field}" {order_direction}{nulls}, "traceId", "spanId""#);
    let predicate = if branches {
        r#""spanType" IN ('agent_run','workflow_run','processor_run','scorer_run','rag_ingestion','tool_call','mcp_tool_call','mcp_server_request','provider_tool_call')"#
    } else {
        r#""parentSpanId" IS NULL"#
    };
    let mut filters = serde_json::Map::new();
    for key in [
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
    ] {
        if let Some(value) = q.get(key) {
            filters.insert(key.to_owned(), json!(value));
        }
    }
    // Count and select using one snapshot, including pages past the last row.
    let sql = if branches {
        format!(
            r#"WITH filtered AS (
        SELECT s.* FROM scarlett_ai_spans s
        WHERE {predicate} AND {{SCOPE}} AND to_jsonb(s) @> $1
        AND ($2::text IS NULL OR CASE WHEN error IS NOT NULL AND error <> 'null'::jsonb THEN 'error' WHEN "endedAt" IS NULL THEN 'running' ELSE 'success' END = $2)
        AND ($5::tstzrange IS NULL OR $5 @> ("startedAt" AT TIME ZONE 'UTC'))
        AND ($6::tstzrange IS NULL OR $6 @> ("endedAt" AT TIME ZONE 'UTC'))
    ), page AS (
        SELECT {FIELDS} AS item FROM filtered s
        {order_by} LIMIT $3 OFFSET $4
    )
    SELECT (SELECT COUNT(*) FROM filtered), COALESCE(jsonb_agg(item),'[]'::jsonb) FROM page"#
        )
    } else {
        let marker_scope = scope.span_predicate("s.");
        // Canonical root per trace, mirroring the delta poll: the living root
        // whose latest scarlett_span_changes marker carries the greatest
        // cursor_id wins, chosen before owner scope and list filters run.
        // Roots without any marker yet survive via LEFT JOIN + NULLS LAST.
        format!(
            r#"WITH canon AS (
        SELECT DISTINCT ON (s."traceId") s.*
        FROM scarlett_ai_spans s
        LEFT JOIN LATERAL (
            SELECT event.cursor_id
            FROM public.scarlett_span_changes event
            WHERE event.trace_id = s."traceId" AND event.span_id = s."spanId"
              AND event.organization_id = COALESCE(s."organizationId",'local')
              AND event.project_id = s.project_id
            ORDER BY event.cursor_id DESC LIMIT 1
        ) marker ON true
        WHERE s."parentSpanId" IS NULL AND {marker_scope}
        ORDER BY s."traceId", marker.cursor_id DESC NULLS LAST, s."spanId"
    ), filtered AS (
        SELECT s.* FROM canon s
        WHERE {{SCOPE}} AND to_jsonb(s) @> $1
        AND ($2::text IS NULL OR CASE WHEN error IS NOT NULL AND error <> 'null'::jsonb THEN 'error' WHEN "endedAt" IS NULL THEN 'running' ELSE 'success' END = $2)
        AND ($5::tstzrange IS NULL OR $5 @> ("startedAt" AT TIME ZONE 'UTC'))
        AND ($6::tstzrange IS NULL OR $6 @> ("endedAt" AT TIME ZONE 'UTC'))
    ), page AS (
        SELECT {FIELDS} AS item FROM filtered s
        {order_by} LIMIT $3 OFFSET $4
    )
    SELECT (SELECT COUNT(*) FROM filtered), COALESCE(jsonb_agg(item),'[]'::jsonb), pg_snapshot_xmin(pg_current_snapshot())::text FROM page"#
        )
    };
    let owner = scope.span_predicate("s.");
    let sql = sql.replace("{SCOPE}", &owner);
    let key = if branches { "branches" } else { "spans" };
    let page_body = |rows: Value,
                     total: i64,
                     delta_cursor: Option<String>|
     -> Result<Value, String> {
        let rows = match rows {
            Value::Array(rows) => rows,
            _ => return Err("invalid trace page".into()),
        };
        let projection = if branches {
            SpanProjection::FullSpan
        } else if light {
            SpanProjection::LightList
        } else {
            SpanProjection::FullTrace
        };
        let spans: Vec<_> = rows.into_iter().map(|v| span(v, projection)).collect();
        let pagination = json!({"page":page,"perPage":per_page,"total":total,"hasMore":offset.saturating_add(per_page)<total});
        Ok(match delta_cursor {
            Some(cursor) => json!({key:spans,"deltaCursor":cursor,"pagination":pagination}),
            None => json!({key:spans,"pagination":pagination}),
        })
    };
    let body = if branches {
        let (total, rows): (i64, Value) = sqlx::query_as(&sql)
            .bind(Value::Object(filters))
            .bind(q.get("status"))
            .bind(per_page)
            .bind(offset)
            .bind(started)
            .bind(ended)
            .fetch_one(c)
            .await
            .map_err(db)?;
        page_body(rows, total, None)?
    } else {
        // The same statement supplies count, items, and the delta watermark
        // (current snapshot xmin), so no separate cursor query runs; empty
        // pages still resolve the scalar alongside the '[]' page.
        let (total, rows, horizon): (i64, Value, String) = sqlx::query_as(&sql)
            .bind(Value::Object(filters))
            .bind(q.get("status"))
            .bind(per_page)
            .bind(offset)
            .bind(started)
            .bind(ended)
            .fetch_one(c)
            .await
            .map_err(db)?;
        page_body(rows, total, Some(format!("{horizon}:0")))?
    };
    Ok((StatusCode::OK, body))
}
#[derive(Clone, Copy)]
enum SpanProjection {
    FullSpan,
    FullTrace,
    LightDetail,
    LightList,
}

fn span(mut v: Value, projection: SpanProjection) -> Value {
    let status = if v["error"].is_null() {
        if v["endedAt"].is_null() {
            "running"
        } else {
            "success"
        }
    } else {
        "error"
    };
    if let Some(o) = v.as_object_mut() {
        if matches!(
            projection,
            SpanProjection::FullSpan | SpanProjection::FullTrace
        ) {
            normalize_tags(o.entry("tags").or_insert_with(|| json!([])));
        }
        if matches!(projection, SpanProjection::LightList) {
            let null = Value::Null;
            for (preview, payload) in [
                ("inputPreview", "input"),
                ("outputPreview", "output"),
                ("errorPreview", "error"),
            ] {
                let value = super::observability_trace_query::preview::read_preview(
                    o.get(preview),
                    o.get(payload).unwrap_or(&null),
                );
                o.insert(preview.to_owned(), value);
            }
        }
        if matches!(
            projection,
            SpanProjection::LightDetail | SpanProjection::LightList
        ) {
            const LIGHT_FIELDS: &[&str] = &[
                "traceId",
                "spanId",
                "name",
                "spanType",
                "isEvent",
                "startedAt",
                "parentSpanId",
                "endedAt",
                "error",
                "status",
                "entityType",
                "entityId",
                "entityName",
                "threadId",
                "resourceId",
                "inputPreview",
                "outputPreview",
                "errorPreview",
                "createdAt",
                "updatedAt",
            ];
            o.retain(|key, _| {
                LIGHT_FIELDS.contains(&key.as_str())
                    || (matches!(projection, SpanProjection::LightList) && key == "metadata")
            });
        }
        if matches!(
            projection,
            SpanProjection::FullTrace | SpanProjection::LightDetail | SpanProjection::LightList
        ) {
            o.insert("status".into(), json!(status));
        }
    }
    v
}

fn normalize_tags(value: &mut Value) {
    let Value::Array(tags) = value else {
        *value = Value::Array(Vec::new());
        return;
    };

    for tag in tags.iter_mut() {
        let Value::String(tag) = tag else {
            continue;
        };
        let start = tag
            .char_indices()
            .find(|(_, character)| !super::factory_js_text::is_whitespace(*character))
            .map_or(tag.len(), |(index, _)| index);
        let end = tag
            .char_indices()
            .rev()
            .find(|(_, character)| !super::factory_js_text::is_whitespace(*character))
            .map_or(start, |(index, character)| index + character.len_utf8());
        tag.truncate(end);
        tag.drain(..start);
    }

    if tags.len() <= 1 {
        if tags
            .first()
            .is_none_or(|tag| tag.as_str().is_none_or(str::is_empty))
        {
            tags.clear();
        }
        return;
    }

    let mut keep = vec![false; tags.len()];
    {
        let mut seen = HashSet::with_capacity(tags.len());
        for (index, tag) in tags.iter().enumerate() {
            if let Some(tag) = tag.as_str()
                && !tag.is_empty()
                && seen.insert(tag)
            {
                keep[index] = true;
            }
        }
    }
    let mut index = 0;
    tags.retain(|_| {
        let retain = keep[index];
        index += 1;
        retain
    });
}

fn db(e: sqlx::Error) -> String {
    e.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_scope_is_explicit_and_fixed() {
        let scope = ObservabilityScope::new(
            &super::super::parity::ProjectScope::new(
                "local",
                crate::units::observability_store::FIXTURE_PROJECT,
            ),
            "local",
        );
        let predicate = scope.span_predicate("s.");
        assert!(predicate.contains("COALESCE(s.\"organizationId\",'local')='local'"));
        assert!(predicate.contains(&format!(
            "s.project_id='{}'::uuid",
            crate::units::observability_store::FIXTURE_PROJECT
        )));
    }
    #[test]
    fn url_values_are_decoded() {
        let q: HashMap<String, String> = form_urlencoded::parse(b"depth=2&traceId=a%2Fb")
            .into_owned()
            .collect();
        assert_eq!(q["depth"], "2");
        assert_eq!(q["traceId"], "a/b");
    }
}
