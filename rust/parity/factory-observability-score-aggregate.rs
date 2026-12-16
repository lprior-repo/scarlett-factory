//! Native POST aggregate over local score rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js:343-460 getScoreAggregateArgsSchema
//! with scoresFilterSchema + commonFilterFields, pg index.js:20814-20989
//! applyScoreFilters/pushScoreIdentity/latestScorePredicate/runScoreAggregateQuery/
//! getScoreAggregate, aggregationSql index.js:19971, shiftRange index.js:20035,
//! changePercent index.js:20057, applyCommonFilters index.js:18794, server adapter
//! parseRouteBody server-adapter-BiJgaEVB.js:1628 with formatZodError
//! error.js:94, observability-new-endpoints-B8cU0TgV.js:1033-1044): the body is a
//! zod object with required `scorerId` string and `aggregation` enum
//! (sum|avg|min|max|count|count_distinct|last), optional `scoreSource` string,
//! optional `filters` (common filter fields plus nested scorerId union,
//! scoreSource, metadata record, deprecated source), and optional
//! `comparePeriod` enum (previous_period|previous_day|previous_week). Unknown
//! keys are stripped. The response is `{value}` or, when comparePeriod is set
//! and filters.timestamp carries both bounds, `{value, previousValue,
//! changePercent}`; comparison shifts both bounds by the period offset and keeps
//! every other filter and exclusivity flag. count_distinct falls through to the
//! pinned default SUM branch; count yields 0 on an empty set and the other
//! aggregations yield null. Both aggregate queries run as scalar subqueries of
//! one statement, so they share a single snapshot. The pinned latest-version
//! predicate keeps only the newest row per score id; the native table has no
//! write-order cursor, so the text primary key stands in for it. The local/local
//! baseline is ANDed with every condition, so explicit scope filters never widen
//! access. Validation issues follow zod shape order; malformed JSON reports the
//! raw parse message under field `body`; a whitespace-only body and a
//! non-object root report field `root`.

use axum::http::StatusCode;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

const STATEMENT_TIMEOUT_SQL: &str = "SET LOCAL statement_timeout = '4s'";
const BASELINE_CONDITION: &str =
    "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const MEASURE_GATE: &str = "jsonb_typeof(payload->'score')='number'";
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const AGGREGATION_ISSUE: &str =
    "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const COMPARE_PERIOD_ISSUE: &str =
    "Invalid option: expected one of \"previous_period\"|\"previous_day\"|\"previous_week\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DATE_ISSUE: &str = "Invalid input: expected date, received Date";
const UNION_ISSUE: &str = "Invalid input";

/// Aggregations accepted by the pinned enum, in schema order.
const AGGREGATIONS: [&str; 7] = ["sum", "avg", "min", "max", "count", "count_distinct", "last"];
/// Comparison periods accepted by the pinned enum, in schema order.
const COMPARE_PERIODS: [&str; 3] = ["previous_period", "previous_day", "previous_week"];
/// Entity types accepted by the pinned nativeEnum, in schema order.
const ENTITY_TYPES: [&str; 15] = [
    "agent",
    "scorer",
    "rag_ingestion",
    "trajectory",
    "input_processor",
    "input_step_processor",
    "output_processor",
    "output_step_processor",
    "tool_result_processor",
    "workflow_step",
    "tool",
    "mcp_server",
    "workflow_run",
    "memory",
    "classifier",
];
/// Equality-filter payload keys in pinned applyCommonFilters push order; each
/// payload key maps one-for-one to the pinned typed column name. The pinned
/// `executionSource ?? source` pair is appended after this list at build time.
const PUSH_EQ_KEYS: [&str; 21] = [
    "traceId",
    "spanId",
    "entityType",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityName",
    "rootEntityVersionId",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "experimentId",
    "environment",
    "serviceName",
];
/// Filter fields in pinned scoresFilterSchema shape order, which fixes the
/// validation issue emission order. The boolean flag is true for the nativeEnum
/// fields (`entityType`, `parentEntityType`, `rootEntityType`).
const FILTER_VALIDATION_KEYS: [(&str, bool); 22] = [
    ("traceId", false),
    ("spanId", false),
    ("entityType", true),
    ("entityName", false),
    ("entityVersionId", false),
    ("parentEntityVersionId", false),
    ("rootEntityVersionId", false),
    ("userId", false),
    ("organizationId", false),
    ("experimentId", false),
    ("serviceName", false),
    ("environment", false),
    ("parentEntityType", true),
    ("parentEntityName", false),
    ("rootEntityType", true),
    ("rootEntityName", false),
    ("resourceId", false),
    ("runId", false),
    ("sessionId", false),
    ("threadId", false),
    ("requestId", false),
    ("executionSource", false),
];

/// Handle `POST /api/observability/scores/aggregate`. The dispatch glue already
/// applied the 262_144-byte body cap; validation runs before the local gate so
/// a disabled store still reports pinned 400 issues, then yields the pinned
/// 501 domain-unavailable body.
pub(super) async fn handle(
    pool: &PgPool,
    body: &[u8],
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let request = match validate(body) {
        Ok(request) => request,
        Err(response) => return Ok(response),
    };
    if !local {
        return Ok((StatusCode::NOT_IMPLEMENTED, json!({"error": DOMAIN_UNAVAILABLE})));
    }
    aggregate(pool, &request).await
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    aggregation: &'static str,
    filters: Option<Filters>,
    compare_period: Option<&'static str>,
}

struct Filters {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    start_exclusive: bool,
    end_exclusive: bool,
    /// Equality conditions in pinned push order.
    eq: Vec<(String, String)>,
    tags: Vec<String>,
    scorer_filter: Option<ScorerFilter>,
    /// `scoreSource ?? source` resolution; truthy-gated when the condition is
    /// built because the pinned filter check is a truthiness gate.
    score_source: Option<String>,
    metadata: Vec<(String, Value)>,
}

enum ScorerFilter {
    Single(String),
    Multiple(Vec<String>),
}

fn validate(body: &[u8]) -> Result<Validated, (StatusCode, Value)> {
    if body.iter().all(u8::is_ascii_whitespace) {
        // The pinned server leaves the body undefined; its zod fallback parses
        // `{}`, fails on the missing scorerId, and rethrows the undefined-root
        // issue unchanged.
        return Err(root_issue("undefined"));
    }
    let parsed: Value = serde_json::from_slice(body).map_err(|_| {
        let message = json_parse_error(&String::from_utf8_lossy(body))
            .unwrap_or_else(|| "Invalid JSON in request body".to_owned());
        body_issue(message)
    })?;
    let Value::Object(root) = parsed else {
        return Err(root_issue(json_type_name(&parsed)));
    };
    let mut issues: Vec<(String, String)> = Vec::new();
    let scorer_id = match root.get("scorerId") {
        Some(Value::String(value)) => value.clone(),
        other => {
            issues.push(string_issue("scorerId", other));
            String::new()
        }
    };
    let score_source = match root.get("scoreSource") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        other => {
            issues.push(string_issue("scoreSource", other));
            None
        }
    };
    let aggregation = match root.get("aggregation").and_then(Value::as_str) {
        Some(name) => match static_member(&AGGREGATIONS, name) {
            Some(static_name) => static_name,
            None => {
                issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
                "sum"
            }
        },
        None => {
            issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
            "sum"
        }
    };
    let filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => Some(validate_filters(filters_root, &mut issues)),
        Some(other) => issues.push((
            "filters".to_owned(),
            format!("Invalid input: expected object, received {}", json_type_name(other)),
        )),
    };
    let compare_period = match root.get("comparePeriod").and_then(Value::as_str) {
        None => None,
        Some(name) => match static_member(&COMPARE_PERIODS, name) {
            Some(static_name) => Some(static_name),
            None => {
                issues.push(("comparePeriod".to_owned(), COMPARE_PERIOD_ISSUE.to_owned()));
                None
            }
        },
    };
    if !issues.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": issues
                    .into_iter()
                    .map(|(field, message)| json!({"field": field, "message": message}))
                    .collect::<Vec<_>>()
            }),
        ));
    }
    Ok(Validated {
        scorer_id,
        score_source,
        aggregation,
        filters,
        compare_period,
    })
}

/// Validates in pinned scoresFilterSchema shape order so issue emission matches
/// zod, then stores equality values for emission in pinned push order.
fn validate_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> Filters {
    let mut filters = Filters {
        start_ms: None,
        end_ms: None,
        start_exclusive: false,
        end_exclusive: false,
        eq: Vec::new(),
        tags: Vec::new(),
        scorer_filter: None,
        score_source: None,
        metadata: Vec::new(),
    };
    match filters_root.get("timestamp") {
        None => {}
        Some(Value::Object(range)) => {
            filters.start_ms = coerce_epoch_ms(range.get("start"), "filters.timestamp.start", issues);
            filters.end_ms = coerce_epoch_ms(range.get("end"), "filters.timestamp.end", issues);
            filters.start_exclusive = boolean_field(
                range,
                "startExclusive",
                "filters.timestamp.startExclusive",
                issues,
            );
            filters.end_exclusive = boolean_field(
                range,
                "endExclusive",
                "filters.timestamp.endExclusive",
                issues,
            );
        }
        Some(other) => issues.push((
            "filters.timestamp".to_owned(),
            format!("Invalid input: expected object, received {}", json_type_name(other)),
        )),
    }
    let mut validated: Vec<(&'static str, String)> = Vec::with_capacity(FILTER_VALIDATION_KEYS.len());
    let mut execution_source: Option<String> = None;
    for (key, is_enum) in FILTER_VALIDATION_KEYS {
        let Some(value) = filters_root.get(key) else {
            continue;
        };
        if is_enum {
            match value.as_str() {
                Some(name) if ENTITY_TYPES.contains(&name) => validated.push((key, name.to_owned())),
                _ => issues.push((format!("filters.{key}"), ENTITY_TYPE_ISSUE.to_owned())),
            }
            continue;
        }
        match value {
            Value::String(text) => {
                if key == "executionSource" {
                    execution_source = Some(text.clone());
                }
                validated.push((key, text.clone()));
            }
            other => issues.push((format!("filters.{key}"), string_issue_message(other))),
        }
    }
    match filters_root.get("tags") {
        None => {}
        Some(Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(tag) => filters.tags.push(tag.clone()),
                    other => issues.push((
                        format!("filters.tags.{index}"),
                        string_issue_message(other),
                    )),
                }
            }
        }
        Some(other) => issues.push((
            "filters.tags".to_owned(),
            format!("Invalid input: expected array, received {}", json_type_name(other)),
        )),
    }
    match filters_root.get("scorerId") {
        None => {}
        Some(Value::String(value)) => filters.scorer_filter = Some(ScorerFilter::Single(value.clone())),
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            let mut union_failed = false;
            for item in items {
                match item {
                    Value::String(id) => ids.push(id.clone()),
                    _ => {
                        union_failed = true;
                        break;
                    }
                }
            }
            if union_failed {
                issues.push(("filters.scorerId".to_owned(), UNION_ISSUE.to_owned()));
            } else {
                filters.scorer_filter = Some(ScorerFilter::Multiple(ids));
            }
        }
        Some(_) => issues.push(("filters.scorerId".to_owned(), UNION_ISSUE.to_owned())),
    }
    let score_source_raw = match filters_root.get("scoreSource") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push(("filters.scoreSource".to_owned(), string_issue_message(other)));
            None
        }
    };
    match filters_root.get("metadata") {
        None | Some(Value::Null) => {}
        Some(Value::Object(metadata)) => {
            for (key, value) in metadata {
                filters.metadata.push((key.clone(), value.clone()));
            }
        }
        Some(other) => issues.push((
            "filters.metadata".to_owned(),
            format!("Invalid input: expected record, received {}", json_type_name(other)),
        )),
    }
    let source_raw = match filters_root.get("source") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push(("filters.source".to_owned(), string_issue_message(other)));
            None
        }
    };
    // Pinned `filters?.scoreSource ?? filters?.source`: a present (even empty)
    // scoreSource wins over source; the truthiness gate applies at build time.
    filters.score_source = score_source_raw.or(source_raw);
    for key in PUSH_EQ_KEYS {
        if let Some((_, value)) = validated.iter().find(|(validated_key, _)| *validated_key == key) {
            filters.eq.push((key.to_owned(), value.clone()));
        }
    }
    // Pinned pushEq("executionSource", filters?.executionSource ?? filters?.source)
    // trails the list above; only an absent pair skips the condition.
    if let Some(resolved) = execution_source.or(source_raw) {
        filters.eq.push(("executionSource".to_owned(), resolved));
    }
    filters
}

fn coerce_epoch_ms(
    value: Option<&Value>,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<i64> {
    let value = value?;
    if value.is_null() {
        return Some(0);
    }
    let epoch_ms = match value {
        Value::Number(number) => {
            let milliseconds = number.as_f64()?;
            if milliseconds.is_finite() {
                Some(milliseconds as i64)
            } else {
                None
            }
        }
        Value::Bool(flag) => Some(if *flag { 1 } else { 0 }),
        Value::String(text) => parse_epoch_ms(text),
        Value::Array(items) => {
            let joined = items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.as_str().to_owned(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join(",");
            parse_epoch_ms(&joined)
        }
        Value::Object(_) => None,
    };
    if epoch_ms.is_none() {
        issues.push((field.to_owned(), DATE_ISSUE.to_owned()));
    }
    epoch_ms
}

/// Approximates `new Date(text)`: RFC3339, space-separated ISO, date-only,
/// month-name, slash, and bare-year forms parse as UTC. The pinned V8 fallback
/// grammar's missing-offset local-time semantics are not replicated; unparseable
/// text reports the pinned invalid-date issue instead.
fn parse_epoch_ms(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if let Ok(moment) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(moment.timestamp_millis());
    }
    for format in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
        "%B %-d, %Y",
        "%B %d, %Y",
        "%m/%d/%Y",
    ] {
        if let Ok(moment) = NaiveDateTime::parse_from_str(trimmed, format) {
            return Some(Utc.from_utc_datetime(&moment).timestamp_millis());
        }
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
    }
    if let Ok(year) = trimmed.parse::<i32>() {
        if (1000..=9999).contains(&year) {
            let date = NaiveDate::from_ymd_opt(year, 1, 1)?;
            return Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
        }
    }
    None
}

fn boolean_field(
    range: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> bool {
    match range.get(key) {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            issues.push((
                field.to_owned(),
                format!("Invalid input: expected boolean, received {}", json_type_name(other)),
            ));
            false
        }
    }
}

fn static_member<'a>(members: &'a [&'static str], name: &str) -> Option<&'static str> {
    members.iter().copied().find(|candidate| *candidate == name)
}

fn string_issue(field: &str, value: Option<&Value>) -> (String, String) {
    (field.to_owned(), string_issue_message(value))
}

fn string_issue_message(value: Option<&Value>) -> String {
    let received = value.map(json_type_name).unwrap_or("undefined");
    format!("Invalid input: expected string, received {received}")
}

fn root_issue(type_name: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {type_name}")}]}),
    )
}

fn body_issue(message: String) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
    )
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

enum Bind {
    Text(String),
    Timestamp(DateTime<Utc>),
    Json(String),
}

fn aggregation_expression(aggregation: &str) -> &'static str {
    match aggregation {
        "avg" => "AVG((payload->>'score')::double precision)",
        "min" => "MIN((payload->>'score')::double precision)",
        "max" => "MAX((payload->>'score')::double precision)",
        "count" => "COUNT((payload->>'score')::double precision)::double precision",
        "last" => "(array_agg((payload->>'score')::double precision ORDER BY timestamp DESC))[1]",
        // The pinned default branch and count_distinct both resolve to SUM for
        // the scores table.
        _ => "SUM((payload->>'score')::double precision)",
    }
}

fn latest_predicate() -> String {
    // The pinned predicate compares write-order cursors; the native table has
    // none, so the text primary key stands in for cursor ordering within the
    // same score id.
    format!(
        "NOT EXISTS (SELECT 1 FROM {TABLE} newer WHERE newer.kind='score' AND newer.payload->>'scoreId' = payload->>'scoreId' AND newer.id > id)"
    )
}

async fn aggregate(pool: &PgPool, request: &Validated) -> Result<(StatusCode, Value), String> {
    let mut transaction = pool.begin().await.map_err(db_error)?;
    sqlx::query(STATEMENT_TIMEOUT_SQL)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
    let result = fetch(&mut transaction, request).await;
    let finalized = transaction.rollback().await.map_err(db_error);
    match result {
        Ok(response) => {
            finalized.map_err(db_error)?;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Score aggregate transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

struct Conditions {
    sql: String,
    binds: Vec<Bind>,
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
) -> Result<(StatusCode, Value), String> {
    let previous_window = request.compare_period.and_then(|period| {
        let filters = request.filters.as_ref()?;
        let start_ms = filters.start_ms?;
        let end_ms = filters.end_ms?;
        Some(shift(start_ms, end_ms, period))
    });
    let comparing = previous_window.is_some();
    let expression = aggregation_expression(request.aggregation);
    let current = build_conditions(request, None)?;
    let mut binds = current.binds;
    let mut sql = format!(
        "SELECT (SELECT {expression} FROM {TABLE} WHERE {}) AS value",
        current.sql
    );
    if let Some((start_ms, end_ms)) = previous_window {
        let previous = build_conditions(request, Some((start_ms, end_ms)))?;
        binds.extend(previous.binds);
        sql.push_str(&format!(
            ", (SELECT {expression} FROM {TABLE} WHERE {}) AS previous_value",
            previous.sql
        ));
    }
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
        };
    }
    let row = query.fetch_one(transaction).await.map_err(db_error)?;
    let value: Option<f64> = row.try_get("value").map_err(db_error)?;
    let previous_value: Option<f64> = if comparing {
        row.try_get("previous_value").map_err(db_error)?
    } else {
        None
    };
    let mut payload = json!({"value": finite_or_null(value)});
    if comparing {
        payload["previousValue"] = finite_or_null(previous_value);
        payload["changePercent"] = change_percent(value, previous_value);
    }
    Ok((StatusCode::OK, payload))
}

fn shift(start_ms: i64, end_ms: i64, period: Option<&'static str>) -> (i64, i64) {
    let offset = match period {
        Some("previous_day") => 86_400_000_i64,
        Some("previous_week") => 604_800_000_i64,
        // previous_period shifts by the window duration itself.
        _ => end_ms.wrapping_sub(start_ms),
    };
    (start_ms.saturating_sub(offset), end_ms.saturating_sub(offset))
}

fn build_conditions(request: &Validated, window: Option<(i64, i64)>) -> Result<Conditions, String> {
    let filters = request.filters.as_ref();
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        MEASURE_GATE.to_owned(),
    ];
    let mut binds: Vec<Bind> = vec![Bind::Text(request.scorer_id.clone())];
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    if let Some(score_source) = &request.score_source {
        binds.push(Bind::Text(score_source.clone()));
        conditions.push(format!("payload->>'scoreSource' = ${}::text", binds.len()));
    }
    let (start_ms, end_ms) =
        window.unwrap_or_else(|| filters.map_or((None, None), |filters| (filters.start_ms, filters.end_ms)));
    if let Some(start_ms) = start_ms {
        let operator = if filters.is_some_and(|filters| filters.start_exclusive) { ">" } else { ">=" };
        binds.push(Bind::Timestamp(timestamp(start_ms)));
        conditions.push(format!("timestamp {operator} ${}::timestamptz", binds.len()));
    }
    if let Some(end_ms) = end_ms {
        let operator = if filters.is_some_and(|filters| filters.end_exclusive) { "<" } else { "<=" };
        binds.push(Bind::Timestamp(timestamp(end_ms)));
        conditions.push(format!("timestamp {operator} ${}::timestamptz", binds.len()));
    }
    let Some(filters) = filters else {
        conditions.push(latest_predicate());
        return Ok(Conditions {
            sql: conditions.join(" AND "),
            binds,
        });
    };
    for (key, value) in &filters.eq {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!("payload->>'{key}' = ${}::text", binds.len()));
    }
    if !filters.tags.is_empty() {
        let array = filters.tags.iter().map(Value::String).collect::<Vec<_>>();
        binds.push(Bind::Json(Value::Array(array).to_string()));
        conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
    }
    match filters.scorer_filter.as_ref() {
        Some(ScorerFilter::Single(value)) => {
            binds.push(Bind::Text(value.clone()));
            conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
        }
        Some(ScorerFilter::Multiple(ids)) if !ids.is_empty() => {
            let mut placeholders = Vec::with_capacity(ids.len());
            for id in ids {
                binds.push(Bind::Text(id.clone()));
                placeholders.push(format!("${}", binds.len()));
            }
            conditions.push(format!("payload->>'scorerId' IN ({})", placeholders.join(", ")));
        }
        _ => {}
    }
    if let Some(score_source) = filters.score_source.as_deref().filter(|value| !value.is_empty()) {
        binds.push(Bind::Text(score_source.to_owned()));
        conditions.push(format!("payload->>'scoreSource' = ${}::text", binds.len()));
    }
    for (key, value) in &filters.metadata {
        binds.push(Bind::Text(key.clone()));
        let key_placeholder = binds.len();
        binds.push(Bind::Json(value.to_string()));
        let value_placeholder = binds.len();
        conditions.push(format!(
            "payload->'metadata'->(${key_placeholder}::text) = ${value_placeholder}::jsonb"
        ));
    }
    conditions.push(latest_predicate());
    Ok(Conditions {
        sql: conditions.join(" AND "),
        binds,
    })
}

fn timestamp(epoch_ms: i64) -> DateTime<Utc> {
    match DateTime::from_timestamp_millis(epoch_ms) {
        Some(moment) => moment,
        None => Utc::now(),
    }
}

/// Matches JS `JSON.stringify(Number(x))`: integral doubles serialize without a
/// trailing `.0`, non-integral doubles keep their shortest round-trip form.
fn finite_or_null(value: Option<f64>) -> Value {
    let Some(number) = value.filter(|number| number.is_finite()) else {
        return Value::Null;
    };
    if number.fract() == 0.0 {
        if let Ok(integer) = i64::try_from(number) {
            return json!(integer);
        }
    }
    serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number)
}

fn change_percent(current: Option<f64>, previous: Option<f64>) -> Value {
    match (current, previous) {
        (Some(current), Some(previous)) if previous != 0.0 => {
            finite_or_null(Some((current - previous) / previous.abs() * 100.0))
        }
        _ => Value::Null,
    }
}

fn db_error(error: sqlx::Error) -> String {
    format!("score aggregate failed: {error}")
}
