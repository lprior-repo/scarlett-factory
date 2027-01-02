use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::types::PgRange;

use super::observability_scope::ObservabilityScope;

const MODE_ENUM: &str = "Invalid option: expected one of \"page\"|\"delta\"";
pub(super) const SIGNAL_STATEMENT_TIMEOUT: &str = "SET LOCAL statement_timeout = '4s'";
const DIRECTION_ENUM: &str = "Invalid option: expected one of \"ASC\"|\"DESC\"";
const AFTER_MIN: &str = "Too small: expected string to have >=1 characters";
pub(super) const AFTER_DELTA_ONLY: &str = "`after` is only allowed when `mode=delta`";
pub(super) const LIMIT_DELTA_ONLY: &str = "`limit` is only allowed when `mode=delta`";
const STRING_ARRAY: &str = "Invalid input: expected string, received array";
const ARRAY_NONEMPTY: &str = "Too small: expected array to be >=1";
/// Pinned `logLevelSchema` enum values for the logs-route `level` filter
/// (`logsFilterSchema.level = z.union([logLevelSchema, z.array(logLevelSchema)])`).
const LEVEL_VALUES: [&str; 5] = ["debug", "info", "warn", "error", "fatal"];
/// Pinned zod `invalid_union` projection (zod v4 en locale): a level value
/// failing both union branches surfaces as one issue at field `level`.
const LEVEL_UNION_INVALID: &str = "Invalid input";

/// Keys transported as jsonb containment equality filters (upstream
/// `commonFilterFields` plus the metrics/log extras this table stores).
const EQ_KEYS: [&str; 19] = [
    "traceId",
    "spanId",
    "scorerId",
    "level",
    "feedbackType",
    "entityId",
    "entityName",
    "entityType",
    "serviceName",
    "environment",
    "runId",
    "threadId",
    "resourceId",
    "sessionId",
    "reviewStatus",
    "executionSource",
    "provider",
    "model",
    "costUnit",
];

const LOG_EQ_KEYS: [&str; 10] = [
    "entityVersionId",
    "experimentId",
    "parentEntityName",
    "parentEntityType",
    "parentEntityVersionId",
    "requestId",
    "rootEntityName",
    "rootEntityType",
    "rootEntityVersionId",
    "source",
];

/// Keys bound as explicit tenant-scope equality on top of the trusted local
/// baseline (null telemetry coalesces to `local`). A requested scope outside
/// the baseline intersects to an honest empty list, never local fallback data.
const SCOPE_KEYS: [&str; 2] = ["userId", "organizationId"];

#[derive(Debug, PartialEq)]
pub(super) enum Bind {
    Text(String),
    Json(String),
    Timestamp(Option<DateTime<Utc>>),
    Range(Option<PgRange<DateTime<Utc>>>),
    TextArray(Vec<String>),
    I64(i64),
}

macro_rules! apply_binds {
    ($query:expr, $binds:expr) => {
        for bind in $binds {
            $query = match bind {
                Bind::Text(value) => $query.bind(value),
                Bind::Json(value) => $query.bind(value),
                Bind::Timestamp(value) => $query.bind(value),
                Bind::Range(value) => $query.bind(value),
                Bind::TextArray(values) => $query.bind(values),
                Bind::I64(value) => $query.bind(value),
            };
        }
    };
}

pub(super) use apply_binds;

#[derive(Debug, PartialEq)]
pub(super) struct ParsedQuery {
    order_dir: &'static str,
    page: i64,
    per_page: i64,
    pub(super) from: Option<DateTime<Utc>>,
    pub(super) to: Option<DateTime<Utc>>,
    pub(super) time_range: Option<PgRange<DateTime<Utc>>>,
    filters: serde_json::Map<String, Value>,
    scope: Vec<(&'static str, String)>,
    tags: Option<Vec<String>>,
    labels: Option<Value>,
    names: Option<Vec<String>>,
    levels: Option<Vec<String>>,
    feedback_review_status: Option<String>,
}

/// Read locally stored observability events. Supported routes are GET collection
/// paths `/api/observability/{metrics,logs,scores,feedback}` and their `/:id`
/// detail forms. Collections support page/perPage, time, trace/span, resource,
/// and explicit tenant-scope filters. The trusted local baseline keeps null or
/// `local` user/organization telemetry visible; requested scopes intersect it
/// fail-closed. `name`/`tags` accept native scalar values alongside JSON
/// arrays. Logs-route `level` accepts repeated values as a pinned enum-array
/// filter (pg `IN` semantics); values outside the pinned enum, JSON array
/// strings and bracket forms project the pinned union issue. The four signal
/// list routes dispatch `mode=delta` to
/// `observability_signal_delta::read_delta`; `after`/`limit` without delta and
/// unknown modes/directions are rejected here with pinned issues.
pub(super) async fn read_scoped(
    client: &PgPool,
    scope: &ObservabilityScope,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), String> {
    let (kind, id) = match path
        .trim_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["api", "observability", resource] => {
            let Ok(kind) = kind_for(resource) else {
                return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"})))
            };
            (kind, None)
        }
        ["api", "observability", resource, id] => {
            let Ok(kind) = kind_for(resource) else {
                return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"})))
            };
            (kind, Some(*id))
        }
        ["observability", resource] => {
            let Ok(kind) = kind_for(resource) else {
                return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"})))
            };
            (kind, None)
        }
        ["observability", resource, id] => {
            let Ok(kind) = kind_for(resource) else {
                return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"})))
            };
            (kind, Some(*id))
        }
        _ => return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"}))),
    };
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let mut issues: Vec<(String, String)> = Vec::new();
    let mut parsed = parse_query(&pairs, &mut issues, kind);
    if !issues.is_empty() {
        return Ok((StatusCode::BAD_REQUEST, validation_body(&issues)));
    }
    let Some(offset) = parsed.page.checked_mul(parsed.per_page) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid pagination"}),
        ));
    };
    match parse_timestamps(&pairs) {
        Ok((from, to)) => {
            parsed.from = from;
            parsed.to = to;
        }
        Err(response) => return Ok(response),
    }
    match super::observability_range::parse("timestamp", get(&pairs, "timestamp")) {
        Ok(time_range) => parsed.time_range = time_range,
        Err(issue) => return Ok((StatusCode::BAD_REQUEST, issue)),
    }

    read_page(client, scope, kind, id, &parsed, offset).await
}

pub(super) async fn transport_logs(
    client: &PgPool,
    scope: &ObservabilityScope,
    page: i64,
    per_page: i64,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    filters: serde_json::Map<String, Value>,
) -> Result<(StatusCode, Value), String> {
    let parsed = ParsedQuery {
        order_dir: "DESC",
        page,
        per_page,
        from,
        to,
        filters,
        time_range: None,
        scope: Vec::new(),
        tags: None,
        labels: None,
        names: None,
        levels: None,
        feedback_review_status: None,
    };
    read_page(client, scope, "log", None, &parsed, (page - 1) * per_page).await
}

#[cfg(test)]
pub(super) async fn read(
    client: &PgPool,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), String> {
    read_scoped(
        client,
        &ObservabilityScope::unscoped_for_test(),
        path,
        query,
    )
    .await
}

async fn read_page(
    client: &PgPool,
    scope: &ObservabilityScope,
    kind: &str,
    id: Option<&str>,
    parsed: &ParsedQuery,
    offset: i64,
) -> Result<(StatusCode, Value), String> {
    let mut transaction = client.begin().await.map_err(db_error)?;
    sqlx::query(SIGNAL_STATEMENT_TIMEOUT)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
    let result = fetch(&mut transaction, scope, kind, id, parsed, offset).await;
    let finalized = transaction.rollback().await.map_err(db_error);
    match result {
        Ok(response) => {
            finalized?;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Read-only observability transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

fn db_error(error: sqlx::Error) -> String {
    error.to_string()
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    scope: &ObservabilityScope,
    kind: &str,
    id: Option<&str>,
    parsed: &ParsedQuery,
    offset: i64,
) -> Result<(StatusCode, Value), String> {
    if let Some(id) = id {
        let (sql, binds) = build_detail_sql(scope, kind, id, parsed);
        let mut detail_query = sqlx::query_scalar::<_, Value>(&sql);
        apply_binds!(detail_query, binds);
        let record: Option<Value> = detail_query
            .fetch_optional(transaction)
            .await
            .map_err(db_error)?;
        return Ok((StatusCode::OK, detail_response(kind, record)));
    }

    let (sql, binds) = build_list_sql(scope, kind, parsed, offset);
    let mut list_query = sqlx::query_as::<_, (i64, Value, String)>(&sql);
    apply_binds!(list_query, binds);
    let (count, data, horizon) = list_query.fetch_one(transaction).await.map_err(db_error)?;
    let has_more = offset.saturating_add(parsed.per_page) < count;
    let key = response_key(kind);
    Ok((
        StatusCode::OK,
        json!({key: data, "pagination": {"page": parsed.page, "perPage": parsed.per_page, "total": count, "hasMore": has_more}, "deltaCursor": format!("{horizon}:0")}),
    ))
}

pub(super) fn parse_query(
    pairs: &[(String, String)],
    issues: &mut Vec<(String, String)>,
    kind: &str,
) -> ParsedQuery {
    let mut filters = serde_json::Map::new();
    let mut scope: Vec<(&'static str, String)> = Vec::new();
    let mut tags: Option<Vec<String>> = None;
    let mut labels: Option<Value> = None;
    let mut names: Option<Vec<String>> = None;
    let mut levels: Option<Vec<String>> = None;
    let mut feedback_review_status = None;

    let log = kind == "log";
    let log_keys: &[&str] = if log { &LOG_EQ_KEYS } else { &[] };
    for key in EQ_KEYS.into_iter().chain(log_keys.iter().copied()) {
        if key == "reviewStatus" && kind == "feedback" {
            match collect(pairs, key).as_slice() {
                [] => {}
                [single] => feedback_review_status = Some((*single).to_owned()),
                _ => issues.push((key.to_owned(), STRING_ARRAY.to_owned())),
            }
            continue;
        }
        if key == "level" && log {
            parse_log_level(pairs, &mut filters, &mut levels, issues);
            continue;
        }
        match collect(pairs, key).as_slice() {
            [] => {}
            [single] => {
                filters.insert(key.to_owned(), json!(single));
            }
            _ => issues.push((key.to_owned(), STRING_ARRAY.to_owned())),
        }
    }
    for key in SCOPE_KEYS {
        match collect(pairs, key).as_slice() {
            [] => {}
            [single] => scope.push((key, (*single).to_owned())),
            _ => issues.push((key.to_owned(), STRING_ARRAY.to_owned())),
        }
    }
    match collect(pairs, "name").as_slice() {
        [] => {}
        [single] => match parse_scalar_or_array(single) {
            Ok(items) if items.is_empty() => {
                issues.push(("name".to_owned(), ARRAY_NONEMPTY.to_owned()))
            }
            Ok(items) => names = Some(items),
            Err(message) => issues.push(("name".to_owned(), message)),
        },
        many => names = Some(many.iter().map(|value| value.to_string()).collect()),
    }
    match collect(pairs, "tags").as_slice() {
        [] => {}
        [single] => match parse_scalar_or_array(single) {
            Ok(items) => tags = Some(items),
            Err(message) => issues.push(("tags".to_owned(), message)),
        },
        many => tags = Some(many.iter().map(|value| value.to_string()).collect()),
    }
    match collect(pairs, "labels").as_slice() {
        [] => {}
        [single] => match parse_labels(single) {
            Ok(value) => labels = Some(value),
            Err(message) => issues.push(("labels".to_owned(), message)),
        },
        _ => issues.push(("labels".to_owned(), STRING_ARRAY.to_owned())),
    }

    let mode_values = collect(pairs, "mode");
    let delta = matches!(mode_values.as_slice(), ["delta"]);
    if let [single] = mode_values.as_slice()
        && !matches!(*single, "page" | "delta")
    {
        issues.push(("mode".to_owned(), MODE_ENUM.to_owned()));
    }
    let order_dir = parse_direction(pairs, issues);
    // Primary logs-query semantics: an empty cursor fails the length rule AND,
    // when delta is not active, the delta-gating rule; both issues are emitted.
    if let [single] = collect(pairs, "after").as_slice() {
        if single.is_empty() {
            issues.push(("after".to_owned(), AFTER_MIN.to_owned()));
        }
        if !delta {
            issues.push(("after".to_owned(), AFTER_DELTA_ONLY.to_owned()));
        }
    }
    if !delta && collect(pairs, "limit").len() == 1 {
        issues.push(("limit".to_owned(), LIMIT_DELTA_ONLY.to_owned()));
    }

    let per_page = get(pairs, "perPage")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(10)
        .clamp(1, 500);
    let page = get(pairs, "page")
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    ParsedQuery {
        order_dir,
        page,
        per_page,
        from: None,
        to: None,
        time_range: None,
        filters,
        scope,
        tags,
        labels,
        names,
        levels,
        feedback_review_status,
    }
}

/// Pinned logs-route level projection. `normalizeQueryParams` keeps repeated
/// plain keys as a string array, which the pinned union schema accepts via its
/// array branch (pg `applySingleOrArrayFilter` -> `pushIn` `"level" IN (...)`).
/// A single value must hit the enum branch verbatim. Bracket children
/// (`level[0]=..`) and JSON array strings (`level=["warn","error"]`) arrive as
/// strings the union rejects — `level` is a ZodUnion, so `wrapSchemaForQueryParams`
/// never applies `jsonQueryParam` — projecting one `invalid_union` issue at
/// field `level` with message "Invalid input".
fn parse_log_level(
    pairs: &[(String, String)],
    filters: &mut serde_json::Map<String, Value>,
    levels: &mut Option<Vec<String>>,
    issues: &mut Vec<(String, String)>,
) {
    let plain = collect(pairs, "level");
    if plain.is_empty() {
        // Bracket children without a plain key: pinned JSON.stringify(children)
        // string fails both union branches.
        if pairs.iter().any(|(name, _)| is_level_bracket(name)) {
            issues.push(("level".to_owned(), LEVEL_UNION_INVALID.to_owned()));
        }
        return;
    }
    let all_valid = plain.iter().all(|value| LEVEL_VALUES.contains(value));
    match plain.as_slice() {
        [single] if all_valid => {
            filters.insert("level".to_owned(), json!(single));
        }
        many if all_valid => {
            *levels = Some(many.iter().map(|value| value.to_string()).collect());
        }
        _ => issues.push(("level".to_owned(), LEVEL_UNION_INVALID.to_owned())),
    }
}

/// Mirrors the pinned bracket regex `^([^[]+)\[([^\]]+)\]$` for the `level`
/// parent: empty children fall through as literal keys and are ignored.
fn is_level_bracket(name: &str) -> bool {
    name.starts_with("level[") && name.ends_with(']') && name.len() > "level[]".len()
}

fn parse_direction(pairs: &[(String, String)], issues: &mut Vec<(String, String)>) -> &'static str {
    match collect(pairs, "direction").as_slice() {
        ["ASC"] => "ASC",
        ["DESC"] => "DESC",
        [_] => {
            issues.push(("direction".to_owned(), DIRECTION_ENUM.to_owned()));
            "DESC"
        }
        _ => "DESC",
    }
}

type TimestampRange = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);

pub(super) fn parse_timestamps(
    pairs: &[(String, String)],
) -> Result<TimestampRange, (StatusCode, Value)> {
    let parse = |key: &str| -> Result<Option<DateTime<Utc>>, (StatusCode, Value)> {
        match get(pairs, key)
            .map(chrono::DateTime::parse_from_rfc3339)
            .transpose()
        {
            Ok(value) => Ok(value.map(|stamp| stamp.with_timezone(&Utc))),
            Err(error) => Err((
                StatusCode::BAD_REQUEST,
                json!({"error": format!("invalid {key} timestamp: {error}")}),
            )),
        }
    };
    Ok((parse("from")?, parse("to")?))
}

/// Shared signal-list WHERE fragment: owner baseline, timestamp bounds and
/// range containment, then the page-mode filters (jsonb containment equality,
/// tenant scope equality, tags/labels containment, name ANY, level ANY mirroring
/// pinned `pushIn`). `start` numbers the fixed timestamp binds (from, to, range
/// occupy start..start+2); variable filters continue from start+3. `col` prefixes
/// the events columns.
pub(super) fn signal_conditions(
    scope: &ObservabilityScope,
    parsed: &ParsedQuery,
    start: i32,
    col: &str,
) -> (Vec<String>, Vec<Bind>, i32) {
    let from_ph = start;
    let to_ph = start + 1;
    let range_ph = start + 2;
    let mut conditions = vec![
        scope.event_predicate(col),
        format!("(${from_ph}::timestamptz IS NULL OR {col}timestamp >= ${from_ph})"),
        format!("(${to_ph}::timestamptz IS NULL OR {col}timestamp <= ${to_ph})"),
        format!("(${range_ph}::tstzrange IS NULL OR ${range_ph} @> {col}timestamp)"),
    ];
    let mut binds = vec![
        Bind::Timestamp(parsed.from),
        Bind::Timestamp(parsed.to),
        Bind::Range(parsed.time_range),
    ];
    let mut next = start + 3;
    if let Some(review_status) = &parsed.feedback_review_status {
        let projection = feedback_review_status_projection(&format!("{col}payload"));
        conditions.push(format!("{projection} = ${next}::text"));
        binds.push(Bind::Text(review_status.clone()));
        next += 1;
    }
    if !parsed.filters.is_empty() {
        conditions.push(format!("{col}payload @> ${next}::jsonb"));
        binds.push(Bind::Json(
            Value::Object(parsed.filters.clone()).to_string(),
        ));
        next += 1;
    }
    for (key, value) in &parsed.scope {
        conditions.push(format!("{col}payload->>'{key}' = ${next}::text"));
        binds.push(Bind::Text(value.clone()));
        next += 1;
    }
    if let Some(tags) = &parsed.tags {
        conditions.push(format!("{col}payload->'tags' @> ${next}::jsonb"));
        binds.push(Bind::Json(
            Value::Array(tags.iter().map(|tag| json!(tag)).collect()).to_string(),
        ));
        next += 1;
    }
    if let Some(labels) = &parsed.labels {
        conditions.push(format!("{col}payload->'labels' @> ${next}::jsonb"));
        binds.push(Bind::Json(labels.to_string()));
        next += 1;
    }
    if let Some(names) = &parsed.names {
        conditions.push(format!("{col}payload->>'name' = ANY(${next}::text[])"));
        binds.push(Bind::TextArray(names.clone()));
        next += 1;
    }
    if let Some(levels) = &parsed.levels {
        conditions.push(format!("{col}payload->>'level' = ANY(${next}::text[])"));
        binds.push(Bind::TextArray(levels.clone()));
        next += 1;
    }
    (conditions, binds, next)
}

fn build_list_sql(
    scope: &ObservabilityScope,
    kind: &str,
    parsed: &ParsedQuery,
    offset: i64,
) -> (String, Vec<Bind>) {
    let mut conditions: Vec<String> = vec!["kind=$1".to_owned()];
    let mut binds: Vec<Bind> = vec![Bind::Text(kind.to_owned())];
    let (shared, shared_binds, next) = signal_conditions(scope, parsed, 2, "");
    conditions.extend(shared);
    binds.extend(shared_binds);
    let projection = if kind == "feedback" {
        feedback_projection("payload", "timestamp")
    } else {
        "payload".to_owned()
    };
    let sql = format!(
        "WITH filtered AS (SELECT payload, timestamp, id FROM scarlett_observability_events WHERE {}), page AS (SELECT payload, timestamp, id FROM filtered ORDER BY timestamp {order}, id {order} LIMIT ${next} OFFSET ${offset_ph}) SELECT (SELECT COUNT(*) FROM filtered), COALESCE(jsonb_agg({projection} ORDER BY timestamp {order}, id {order}),'[]'::jsonb), pg_snapshot_xmin(pg_current_snapshot())::text FROM page",
        conditions.join(" AND "),
        order = parsed.order_dir,
        offset_ph = next + 1,
    );
    binds.push(Bind::I64(parsed.per_page));
    binds.push(Bind::I64(offset));
    (sql, binds)
}

fn build_detail_sql(
    scope: &ObservabilityScope,
    kind: &str,
    id: &str,
    parsed: &ParsedQuery,
) -> (String, Vec<Bind>) {
    let mut conditions: Vec<String> = vec![
        "kind=$1".to_owned(),
        "id=$2".to_owned(),
        scope.event_predicate(""),
    ];
    let mut binds: Vec<Bind> = vec![Bind::Text(kind.to_owned()), Bind::Text(id.to_owned())];
    for (next, (key, value)) in (3_i32..).zip(&parsed.scope) {
        conditions.push(format!("payload->>'{key}' = ${next}::text"));
        binds.push(Bind::Text(value.clone()));
    }
    let projection = if kind == "feedback" {
        feedback_projection("payload", "timestamp")
    } else {
        "payload".to_owned()
    };
    let sql = format!(
        "SELECT {projection} FROM scarlett_observability_events WHERE {}",
        conditions.join(" AND ")
    );
    (sql, binds)
}

fn feedback_review_status_projection(payload: &str) -> String {
    format!(
        "CASE WHEN {payload}->>'reviewStatus' = 'reviewed' THEN 'reviewed' ELSE 'needs-review' END"
    )
}

pub(super) fn feedback_projection(payload: &str, timestamp: &str) -> String {
    let review_status = feedback_review_status_projection(payload);
    format!(
        "({payload} || jsonb_build_object('timestamp', to_char({timestamp} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"'), 'reviewStatus', {review_status}))"
    )
}

pub(super) fn validation_body(issues: &[(String, String)]) -> Value {
    let items = issues
        .iter()
        .map(|(field, message)| json!({"field": field, "message": message}))
        .collect::<Vec<_>>();
    json!({"error":"Invalid query parameters","issues":items})
}

fn detail_response(kind: &str, record: Option<Value>) -> Value {
    let key = match kind {
        "score" => "score",
        "feedback" => "feedback",
        _ => "record",
    };
    json!({key:record.unwrap_or(Value::Null)})
}

pub(super) fn response_key(kind: &str) -> &'static str {
    match kind {
        "metric" => "metrics",
        "log" => "logs",
        "score" => "scores",
        _ => "feedback",
    }
}

pub(super) fn kind_for(resource: &str) -> Result<&'static str, String> {
    match resource {
        "metrics" => Ok("metric"),
        "logs" => Ok("log"),
        "scores" => Ok("score"),
        "feedback" => Ok("feedback"),
        _ => Err("unsupported observability resource".into()),
    }
}

pub(super) fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn collect<'a>(pairs: &'a [(String, String)], key: &str) -> Vec<&'a str> {
    pairs
        .iter()
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
        .collect()
}

/// Native scalar compatibility: the native app accepts a bare query value as a
/// single-item name/tag filter. A value that parses as a JSON array keeps the
/// strict contract (empty arrays and non-string items are rejected precisely);
/// every other value is the literal scalar.
fn parse_scalar_or_array(raw: &str) -> Result<Vec<String>, String> {
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw) {
        let mut result = Vec::with_capacity(items.len());
        for item in items {
            match item {
                Value::String(text) => result.push(text),
                other => {
                    return Err(format!(
                        "Invalid input: expected string, received {}",
                        json_type_name(&other)
                    ));
                }
            }
        }
        Ok(result)
    } else {
        Ok(vec![raw.to_owned()])
    }
}

fn parse_labels(raw: &str) -> Result<Value, String> {
    let parsed: Value =
        serde_json::from_str(raw).map_err(|error| format!("Invalid JSON: {error}"))?;
    let Value::Object(object) = parsed else {
        return Err(format!(
            "Invalid input: expected object, received {}",
            json_type_name(&parsed)
        ));
    };
    let mut result = serde_json::Map::new();
    for (key, value) in object {
        match value {
            Value::String(text) => {
                result.insert(key, Value::String(text));
            }
            other => {
                return Err(format!(
                    "Invalid input: expected string, received {}",
                    json_type_name(&other)
                ));
            }
        }
    }
    Ok(Value::Object(result))
}

use scarlett_core::domain::js_text::json_type_name;

#[cfg(test)]
#[path = "factory-observability-events-tests.rs"]
mod tests;
