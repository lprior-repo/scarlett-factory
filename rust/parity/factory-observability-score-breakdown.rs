//! Native POST breakdown over local score rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js:466-474
//! getScoreBreakdownArgsSchema with scoresFilterSchema + commonFilterFields,
//! pg index.js:20991-21014 getScoreBreakdown, resolveGroupBy index.js:19990,
//! aggregationSql index.js:19971, dimensionsFromRow index.js:20023,
//! pushScoreIdentity index.js:20827, applyScoreFilters index.js:20814,
//! applyCommonFilters index.js:18794, SCORE_TYPED_COLUMNS index.js:18124,
//! COMPLEX_GROUP_BY_EXCLUDED index.js:20109, server adapter
//! parseRouteBody server-adapter-BiJgaEVB.js:1628 with formatZodError
//! error.js:94, handleError error.js:104, observability-new-endpoints-
//! B8cU0TgV.js:1047-1059): the body is a zod object with required `scorerId`
//! string, required `groupBy` non-empty string array, required `aggregation`
//! enum (sum|avg|min|max|count|count_distinct|last), optional `scoreSource`
//! string, and optional `filters` (common filter fields plus nested scorerId
//! union, scoreSource, metadata record, deprecated source). Unknown keys are
//! stripped. The response is `{groups: [{dimensions, value}]}` ordered by
//! aggregated value descending with nulls last; dimension values map null and
//! empty string to null and everything else through `String(v)`; `value` maps
//! `Number(row.value ?? 0)`, so a null aggregate serializes as 0.
//!
//! resolveGroupBy accepts only the pinned typed columns of the score events
//! table minus the complex excluded set: every text/timestamp/double column of
//! SCORE_EVENT_COLUMNS plus COMMON_CONTEXT_COLUMNS plus scoreTraceId; the
//! bigserial cursor, xid8 transaction id, text[] tags, and jsonb metadata/scope
//! columns are never typed. A key outside that set throws
//! `Invalid groupBy column(s): ${key}` before any filter runs; the pinned
//! dispatch wraps it through handleError into HTTP 500 with the raw message as
//! `{error}`. Native group keys map one-for-one onto the score payload: text
//! keys select `payload->>'key'`, `score` casts the payload number to double
//! precision so grouping matches the pinned numeric equality, and `timestamp`
//! uses the native timestamptz column. Dimension rendering mirrors
//! dimensionsFromRow: missing or empty text is null, the score dimension is
//! rendered through the JS `String(Number(x))` spelling, and timestamps through
//! the JS `Date.prototype.toString()` local-time form.
//!
//! Validation issues follow zod shape order (scorerId, scoreSource, groupBy,
//! aggregation, filters); malformed JSON reports the raw parse message under
//! field `body`; a whitespace-only body and a non-object root report field
//! `root`. After body validation the pinned dispatch merges
//! `{...queryParams, ...body}` and pickParams projects the schema keys without
//! revalidation; only `scoreSource` falls back to the raw query value, and a
//! repeated query value binds the node-postgres array-literal text form. Query
//! `filters` never becomes structured scope: the pinned applyScoreFilters reads
//! properties off the stringified or array value and finds none.
//!
//! The breakdown runs on a freshly acquired connection marked close-on-drop
//! before BEGIN. When the request deadline drops the begin future after
//! PostgreSQL accepted BEGIN but before SQLx observed ReadyForQuery,
//! transaction depth stays 0 and the rollback guard queues nothing; the mark
//! guarantees the socket is closed instead of rejoining the pool with an open
//! transaction (sqlx-postgres 0.8.6 transaction.rs begin). A confirmed
//! rollback hands the socket back explicitly via PoolConnection::return_to_pool,
//! which bypasses the mark.

use axum::http::StatusCode;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_hono_query::{pg_array_text, project};

const DATE_LIMIT_MS: i64 = 8_640_000_000_000_000;
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const MEASURE_GATE: &str = "jsonb_typeof(payload->'score')='number'";
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DATE_ISSUE: &str = "Invalid input: expected date, received Date";
const UNION_ISSUE: &str = "Invalid input";
const GROUP_BY_MIN_ISSUE: &str = "Too small: expected array to have >=1 items";
const GROUP_BY_INVALID_PREFIX: &str = "Invalid groupBy column(s): ";

/// Aggregations accepted by the pinned enum, in schema order.
const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];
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
/// Group-by keys accepted by the pinned resolveGroupBy: the typed columns of
/// SCORE_EVENT_COLUMNS (bigserial cursor, xid8 transaction id, text[] tags and
/// jsonb metadata/scope excluded by type) minus COMPLEX_GROUP_BY_EXCLUDED,
/// which removes nothing further from this set.
const GROUP_BY_COLUMNS: [&str; 33] = [
    "scoreId",
    "timestamp",
    "scorerId",
    "scorerVersion",
    "scoreSource",
    "score",
    "reason",
    "traceId",
    "spanId",
    "experimentId",
    "entityType",
    "entityId",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityId",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityId",
    "rootEntityName",
    "rootEntityVersionId",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "environment",
    "executionSource",
    "serviceName",
    "scoreTraceId",
];

/// Handle `POST /api/observability/scores/breakdown`. The dispatch glue already
/// applied the 262_144-byte body cap and captured the raw content type and query
/// string; validation runs before the local gate so a disabled store still
/// reports pinned 400 issues, then yields the pinned 501 domain-unavailable
/// body. An unresolved group-by key reports the pinned 500 body with the raw
/// resolveGroupBy message.
pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let Some(Value::Object(root)) = body else {
        return Ok(root_issue(super::factory_js_text::json_type(body.as_ref())));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err(response) => return Ok(response),
    };
    apply_query_fallbacks(&mut request, query);
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    let resolved = match resolve_group_by(&request.group_by) {
        Ok(resolved) => resolved,
        Err(message) => {
            return Ok((
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": message}),
            ));
        }
    };
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Score breakdown is busy"}),
        ));
    };
    tokio::time::timeout(QUERY_DEADLINE, breakdown(pool, &request, &resolved))
        .await
        .map_err(|_| "score breakdown deadline elapsed".to_owned())?
}

/// Pinned dispatch merge `{...queryParams, ...body}` with pickParams
/// projection: body wins per key and only the optional `scoreSource` falls
/// back to the query string. Query `filters` stays inert because the pinned
/// applyScoreFilters reads properties off the raw string/array value and finds
/// none; `scorerId`, `groupBy`, and `aggregation` are zod-required and always
/// present from the body.
fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    let mut projection = project(query, &["scoreSource"]);
    if request.score_source.is_none() {
        request.score_source = projection.shift_remove("scoreSource").and_then(|values| {
            if values.len() == 1 {
                values.into_iter().next()
            } else {
                Some(pg_array_text(&values))
            }
        });
    }
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    group_by: Vec<String>,
    aggregation: &'static str,
    filters: Option<Filters>,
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
    metadata: Option<Value>,
}

enum ScorerFilter {
    Single(String),
    Multiple(Vec<String>),
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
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
    let group_by = match root.get("groupBy") {
        Some(Value::Array(items)) => {
            let mut keys = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(key) => keys.push(key.clone()),
                    other => issues.push((
                        format!("groupBy.{index}"),
                        string_issue_message(Some(other)),
                    )),
                }
            }
            if items.is_empty() {
                issues.push(("groupBy".to_owned(), GROUP_BY_MIN_ISSUE.to_owned()));
            }
            keys
        }
        Some(other) => {
            issues.push((
                "groupBy".to_owned(),
                format!(
                    "Invalid input: expected array, received {}",
                    json_type_name(other)
                ),
            ));
            Vec::new()
        }
        None => {
            issues.push((
                "groupBy".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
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
        Some(other) => {
            issues.push((
                "filters".to_owned(),
                format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(other)
                ),
            ));
            None
        }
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
        group_by,
        aggregation,
        filters,
    })
}
/// Pinned resolveGroupBy over the score typed columns without a labels
/// fallback: a key outside the accepted set throws before any filter runs.
fn resolve_group_by(keys: &[String]) -> Result<Vec<String>, String> {
    let mut resolved = Vec::with_capacity(keys.len());
    for key in keys {
        if !GROUP_BY_COLUMNS.contains(&key.as_str()) {
            return Err(format!("{GROUP_BY_INVALID_PREFIX}{key}"));
        }
        resolved.push(key.clone());
    }
    Ok(resolved)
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
        metadata: None,
    };
    match filters_root.get("timestamp") {
        None => {}
        Some(Value::Object(range)) => {
            filters.start_ms =
                coerce_epoch_ms(range.get("start"), "filters.timestamp.start", issues);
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
            format!(
                "Invalid input: expected object, received {}",
                json_type_name(other)
            ),
        )),
    }
    let mut validated: Vec<(&'static str, String)> =
        Vec::with_capacity(FILTER_VALIDATION_KEYS.len());
    let mut execution_source: Option<String> = None;
    for (key, is_enum) in FILTER_VALIDATION_KEYS {
        let Some(value) = filters_root.get(key) else {
            continue;
        };
        if is_enum {
            match value.as_str() {
                Some(name) if ENTITY_TYPES.contains(&name) => {
                    validated.push((key, name.to_owned()))
                }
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
            other => issues.push((format!("filters.{key}"), string_issue_message(Some(other)))),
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
                        string_issue_message(Some(other)),
                    )),
                }
            }
        }
        Some(other) => issues.push((
            "filters.tags".to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                json_type_name(other)
            ),
        )),
    }
    match filters_root.get("scorerId") {
        None => {}
        Some(Value::String(value)) => {
            filters.scorer_filter = Some(ScorerFilter::Single(value.clone()))
        }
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
            issues.push((
                "filters.scoreSource".to_owned(),
                string_issue_message(Some(other)),
            ));
            None
        }
    };
    match filters_root.get("metadata") {
        None | Some(Value::Null) => {}
        Some(Value::Object(metadata)) => {
            if !metadata.is_empty() {
                filters.metadata = Some(Value::Object(metadata.clone()));
            }
        }
        Some(other) => issues.push((
            "filters.metadata".to_owned(),
            format!(
                "Invalid input: expected record, received {}",
                json_type_name(other)
            ),
        )),
    }
    let source_raw = match filters_root.get("source") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push((
                "filters.source".to_owned(),
                string_issue_message(Some(other)),
            ));
            None
        }
    };
    // Pinned `filters?.scoreSource ?? filters?.source`: a present (even empty)
    // scoreSource wins over source; the truthiness gate applies at build time.
    filters.score_source = score_source_raw.or_else(|| source_raw.clone());
    for key in PUSH_EQ_KEYS {
        if let Some((_, value)) = validated
            .iter()
            .find(|(validated_key, _)| *validated_key == key)
        {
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
    let epoch_ms = match value {
        Value::Null => Some(0),
        Value::Number(number) => number
            .as_f64()
            .filter(|milliseconds| milliseconds.abs() <= DATE_LIMIT_MS as f64)
            .map(|milliseconds| milliseconds as i64),
        Value::Bool(flag) => Some(if *flag { 1 } else { 0 }),
        Value::String(text) => parse_epoch_ms(text),
        Value::Array(_) => parse_epoch_ms(&date_array_to_string(value)),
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
    let text = text.trim();
    super::factory_decision_query::date_millis(text)
        .or_else(|| {
            ["%B %d, %Y", "%b %d %Y", "%m/%d/%Y", "%Y/%m/%d", "%Y-%m-%d"]
                .into_iter()
                .find_map(|format| NaiveDate::parse_from_str(text, format).ok())
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .map(|date| date.and_utc().timestamp_millis())
        })
        .filter(|time| time.unsigned_abs() <= DATE_LIMIT_MS as u64)
}

fn date_array_to_string(value: &Value) -> String {
    match value {
        Value::Array(items) => items
            .iter()
            .map(date_array_to_string)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        scalar => scalar.to_string(),
    }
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
                format!(
                    "Invalid input: expected boolean, received {}",
                    json_type_name(other)
                ),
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
    TextArray(Vec<String>),
    Timestamp(DateTime<Utc>),
    EpochMillis(i64),
    Json(Value),
}

/// Pinned aggregationSql over the score measure: count casts to double
/// precision, last takes the newest score per group ordered by timestamp, and
/// the default branch (including count_distinct) resolves to SUM for scores.
fn aggregation_expression(aggregation: &str) -> &'static str {
    match aggregation {
        "avg" => "AVG((payload->>'score')::double precision)",
        "min" => "MIN((payload->>'score')::double precision)",
        "max" => "MAX((payload->>'score')::double precision)",
        "count" => "COUNT((payload->>'score')::double precision)::double precision",
        "last" => "(array_agg((payload->>'score')::double precision ORDER BY timestamp DESC))[1]",
        _ => "SUM((payload->>'score')::double precision)",
    }
}

/// One resolved group-by key with its pinned select expression: text columns
/// read the payload, the score dimension casts to double precision so grouping
/// matches pinned numeric equality, and the timestamp dimension uses the
/// native timestamptz column.
fn dimension_expression(key: &str) -> String {
    match key {
        "score" => "(payload->>'score')::double precision".to_owned(),
        "timestamp" => "timestamp".to_owned(),
        _ => {
            // GROUP_BY_COLUMNS membership was validated before this runs, so
            // the key is a pinned typed column name spelled as a SQL identifier.
            format!("payload->>'{key}'")
        }
    }
}

async fn breakdown(
    pool: &PgPool,
    request: &Validated,
    resolved: &[String],
) -> Result<(StatusCode, Value), String> {
    let mut connection = pool.acquire().await.map_err(db_error)?;
    // Mark before BEGIN: when the request deadline drops the begin future after
    // PostgreSQL accepted BEGIN but before SQLx observed ReadyForQuery, the
    // transaction depth stays 0 and the rollback guard queues nothing. The mark
    // guarantees the socket is closed instead of rejoining the pool with an open
    // transaction (sqlx-postgres 0.8.6 transaction.rs begin).
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(db_error)?;
    let result = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(db_error)?;
        fetch(&mut transaction, request, resolved).await
    }
    .await;
    let finalized = transaction.rollback().await.map_err(db_error);
    match result {
        Ok(response) => {
            finalized?;
            // Confirmed rollback and depth back to zero: hand the socket to the
            // pool explicitly (ping + release). return_to_pool takes the live
            // connection out, so the close-on-drop mark is bypassed and the
            // PoolConnection drop only runs pool maintenance.
            connection.return_to_pool().await;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Score breakdown transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
    resolved: &[String],
) -> Result<(StatusCode, Value), String> {
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        MEASURE_GATE.to_owned(),
    ];
    let mut binds = Vec::new();
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    // Pinned pushScoreIdentity gates the score source on `!== undefined`.
    if let Some(value) = &request.score_source {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!("payload->>'scoreSource' = ${}::text", binds.len()));
    }
    if let Some(filters) = request.filters.as_ref() {
        if let Some(start_ms) = filters.start_ms {
            let operator = if filters.start_exclusive { ">" } else { ">=" };
            conditions.push(time_bound(&mut binds, operator, start_ms)?);
        }
        if let Some(end_ms) = filters.end_ms {
            let operator = if filters.end_exclusive { "<" } else { "<=" };
            conditions.push(time_bound(&mut binds, operator, end_ms)?);
        }
        apply_filters(&mut conditions, &mut binds, filters);
    }
    let mut selection = String::new();
    let mut grouping = String::new();
    for (index, key) in resolved.iter().enumerate() {
        let expression = dimension_expression(key);
        if index > 0 {
            selection.push_str(", ");
            grouping.push_str(", ");
        }
        selection.push_str(&format!("{expression} AS group_by_{index}"));
        grouping.push_str(&expression);
    }
    let sql = format!(
        "SELECT {selection}, {} AS \"value\" FROM {TABLE} WHERE {} GROUP BY {grouping} ORDER BY \"value\" DESC NULLS LAST",
        aggregation_expression(request.aggregation),
        conditions.join(" AND ")
    );
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::TextArray(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::EpochMillis(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
        };
    }
    let rows = query.fetch_all(transaction).await.map_err(db_error)?;
    let mut groups = Vec::with_capacity(rows.len());
    for row in rows {
        let mut dimensions = serde_json::Map::with_capacity(resolved.len());
        for (index, key) in resolved.iter().enumerate() {
            let column = format!("group_by_{index}");
            let value = match key.as_str() {
                "score" => row
                    .try_get::<Option<f64>, _>(column.as_str())
                    .map_err(db_error)?
                    .map(js_number_string),
                "timestamp" => row
                    .try_get::<Option<DateTime<Utc>>, _>(column.as_str())
                    .map_err(db_error)?
                    .map(js_date_string),
                _ => row
                    .try_get::<Option<String>, _>(column.as_str())
                    .map_err(db_error)?
                    .filter(|text| !text.is_empty()),
            };
            dimensions.insert(key.clone(), value.map(Value::String).unwrap_or(Value::Null));
        }
        // Pinned Number(row.value ?? 0): a null aggregate serializes as 0.
        let value: Option<f64> = row.try_get("value").map_err(db_error)?;
        groups.push(json!({
            "dimensions": Value::Object(dimensions),
            "value": finite_or_null(value.or(Some(0.0))),
        }));
    }
    Ok((StatusCode::OK, json!({"groups": groups})))
}

fn apply_filters(conditions: &mut Vec<String>, binds: &mut Vec<Bind>, filters: &Filters) {
    for (key, value) in &filters.eq {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!("payload->>'{key}' = ${}::text", binds.len()));
    }
    if !filters.tags.is_empty() {
        binds.push(Bind::Json(json!(filters.tags)));
        conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
    }
    match filters.scorer_filter.as_ref() {
        Some(ScorerFilter::Single(value)) => {
            binds.push(Bind::Text(value.clone()));
            conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
        }
        Some(ScorerFilter::Multiple(ids)) if !ids.is_empty() => {
            // The top-level scorer identity already requires equality with a
            // single scorer, so use one array bind for the nested constraint.
            binds.push(Bind::TextArray(ids.clone()));
            conditions.push(format!(
                "payload->>'scorerId' = ANY(${}::text[])",
                binds.len()
            ));
        }
        _ => {}
    }
    if let Some(score_source) = filters
        .score_source
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        binds.push(Bind::Text(score_source.to_owned()));
        conditions.push(format!("payload->>'scoreSource' = ${}::text", binds.len()));
    }
    if let Some(metadata) = &filters.metadata {
        binds.push(Bind::Json(metadata.clone()));
        conditions.push(format!(
            "NOT EXISTS (SELECT 1 FROM jsonb_each(${}::jsonb) AS filter(key, value) \
             WHERE payload->'metadata'->filter.key IS DISTINCT FROM filter.value)",
            binds.len()
        ));
    }
}

fn time_bound(binds: &mut Vec<Bind>, operator: &str, epoch_ms: i64) -> Result<String, String> {
    if epoch_ms.unsigned_abs() > DATE_LIMIT_MS as u64 {
        return Err("score breakdown comparison has a date outside the supported range".to_owned());
    }
    if let Some(moment) =
        DateTime::from_timestamp_millis(epoch_ms).filter(|time| time.year() > -4712)
    {
        binds.push(Bind::Timestamp(moment));
        Ok(format!(
            "timestamp {operator} ${}::timestamptz",
            binds.len()
        ))
    } else {
        // The JavaScript date domain extends past chrono and before PostgreSQL's
        // earliest timestamptz. Retain exact bounds rather than truncating or using now.
        binds.push(Bind::EpochMillis(epoch_ms));
        Ok(format!(
            "extract(epoch FROM timestamp) * 1000 {operator} ${}::bigint",
            binds.len()
        ))
    }
}

/// Matches JS `JSON.stringify(Number(x))`: integral doubles serialize without a
/// trailing `.0`, non-integral doubles keep their shortest round-trip form.
fn finite_or_null(value: Option<f64>) -> Value {
    let Some(number) = value.filter(|number| number.is_finite()) else {
        return Value::Null;
    };
    if number.fract() == 0.0 {
        if number >= i64::MIN as f64 && number < -(i64::MIN as f64) {
            return json!(number as i64);
        }
    }
    serde_json::Number::from_f64(number).map_or(Value::Null, Value::Number)
}

/// JS `String(Number(x))` for dimension values: integral doubles drop the
/// trailing `.0`, otherwise the shortest round-trip form is used. The JS
/// exponential spelling (`1e+21`) diverges from serde_json's shortest form
/// only beyond the practical score domain.
fn js_number_string(value: f64) -> String {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value < -(i64::MIN as f64) {
        return (value as i64).to_string();
    }
    serde_json::Number::from_f64(value).map_or_else(|| value.to_string(), |number| number.to_string())
}

/// JS `Date.prototype.toString()` in the process-local time zone: the pinned
/// node-postgres driver parses timestamptz into a Date and stringifies it in
/// the runtime time zone, so the native rendering uses the same local offset.
fn js_date_string(time: DateTime<Utc>) -> String {
    let local = time.with_timezone(&chrono::Local);
    format!(
        "{} GMT{} ({})",
        local.format("%a %b %d %Y %H:%M:%S"),
        local.format("%z"),
        local.format("%Z")
    )
}

fn db_error(error: sqlx::Error) -> String {
    format!("score breakdown failed: {error}")
}
