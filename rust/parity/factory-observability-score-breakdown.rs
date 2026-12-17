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
use chrono::{DateTime, Utc};
use mastra_om::observe::observer_datetime::{ObserverDateError, js_date_zone};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_hono_query::{pg_array_text, project};
use super::observability_date_input::coerce;
use super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, original_timestamp,
};

#[path = "factory-observability-score-breakdown/date.rs"]
pub mod date;

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const SCORE_SOURCE: &str = "COALESCE(payload->>'scoreSource', payload->>'source')";
const EXECUTION_SOURCE: &str = "COALESCE(payload->>'executionSource', payload->>'source')";
// The score measure must be a JSON number AND representable as a double so a
// single unrepresentable row cannot abort the whole aggregation; rows outside
// the double domain are excluded (pinned String(Number(x)) would spell them
// Infinity, an extreme edge outside the practical score domain).
const MEASURE_GATE: &str = "jsonb_typeof(payload->'score')='number' AND abs((payload->'score')::numeric) <= 1.7976931348623157e308";
const TABLE: &str = "scarlett_observability_events";
// Native result budget. The pinned handler returns every group with no cap, so
// a wide scorer fan-out serializes unbounded rows; cap groups and serialized
// bytes and report a documented overflow when either is exceeded.
const MAX_GROUPS: usize = 1024;
const RAW_DIMENSION_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const RESPONSE_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const OVERFLOW_ISSUE: &str = "Score breakdown result exceeds native limit";
const DATE_STYLE_ISSUE: &str = "Score breakdown timestamp rendering requires ISO DateStyle";
const DATE_DOMAIN: &str = "Score breakdown date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str =
    "Score breakdown date label is not available in the process time zone";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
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
) -> Result<(StatusCode, Vec<u8>), AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, value) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok(respond(status, value));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, value)) => return Ok(respond(status, value)),
    };
    apply_query_fallbacks(&mut request, query);
    if !local {
        return Ok(respond(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    let resolved = match resolve_group_by(&request.group_by) {
        Ok(resolved) => resolved,
        Err(message) => {
            return Ok(respond(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": message}),
            ));
        }
    };
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Score breakdown is busy"}),
        ));
    };
    let outcome = tokio::time::timeout(QUERY_DEADLINE, breakdown(pool, &request, &resolved))
        .await
        .map_err(|_| AggregateError::Deadline("score breakdown"))??;
    match outcome {
        FetchOutcome::Early(response) => Ok(response),
        FetchOutcome::Rows(rows) => encode_groups(rows, &resolved, &request.aggregation),
    }
}

enum FetchOutcome {
    Rows(Vec<sqlx::postgres::PgRow>),
    Early((StatusCode, Vec<u8>)),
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
    // Collapse duplicate group-by keys in first-occurrence order: the pinned
    // dimensions object is keyed by column name, so a repeated key would only
    // duplicate the same SQL grouping term.
    let mut seen = std::collections::HashSet::with_capacity(resolved.len());
    resolved.retain(|key| seen.insert(key.clone()));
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
    // Shared JSON-only `new Date(value)` coercion: TimeClip-checked numeric
    // bounds, parse_js_date for strings, Array.prototype.toString join for
    // arrays, and shape-classified object throws, matching the scalar aggregate.
    coerce(value)
        .map_err(|message| issues.push((field.to_owned(), message.to_owned())))
        .ok()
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
/// matches pinned numeric equality, and the timestamp dimension projects the
/// exact session text form that the pinned node-postgres driver parses.
fn dimension_expression(key: &str) -> String {
    match key {
        "score" => "(payload->>'score')::double precision".to_owned(),
        "timestamp" => "\"timestamp\"::text".to_owned(),
        "scoreSource" => SCORE_SOURCE.to_owned(),
        "executionSource" => EXECUTION_SOURCE.to_owned(),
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
) -> Result<FetchOutcome, AggregateError> {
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
) -> Result<FetchOutcome, AggregateError> {
    let date_style: String = sqlx::query_scalar::<_, String>("SELECT current_setting('DateStyle')")
        .fetch_one(&mut *transaction)
        .await
        .map_err(db_error)?;
    let style = date_style
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    if style != "ISO" {
        return Ok(FetchOutcome::Early(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": DATE_STYLE_ISSUE}),
        )));
    }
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
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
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
    let where_clause = conditions.join(" AND ");
    // Fetch one row past the group cap so an exact-limit response is not
    // mistaken for overflow; exceeding MAX_GROUPS reports the documented 500.
    let limit = format!("LIMIT {}", MAX_GROUPS + 1);
    let mut selection = String::new();
    let mut grouping = String::new();
    let mut bounded_projection = String::new();
    let mut raw_bytes = "0::bigint".to_owned();
    for (index, key) in resolved.iter().enumerate() {
        let expression = dimension_expression(key);
        if index > 0 {
            selection.push_str(", ");
            grouping.push_str(", ");
            bounded_projection.push_str(", ");
        }
        selection.push_str(&format!("{expression} AS group_by_{index}"));
        grouping.push_str(&expression);
        bounded_projection.push_str(&format!(
            "CASE WHEN NOT overflow THEN group_by_{index} END AS group_by_{index}"
        ));
        if !matches!(key.as_str(), "score" | "timestamp") {
            raw_bytes.push_str(&format!(
                " + COALESCE(octet_length(group_by_{index}), 0)::bigint"
            ));
        }
    }
    let latest_projection = if request.aggregation == "last" {
        ", (extract(epoch FROM MAX(\"timestamp\")) * 1000000)::bigint AS group_latest_micros"
    } else {
        ""
    };
    let grouped = format!(
        "SELECT {selection}, {} AS \"value\", COUNT(*) AS group_cnt{latest_projection} \
         FROM {TABLE} WHERE {where_clause} \
         GROUP BY {grouping} ORDER BY \"value\" DESC NULLS LAST {limit}",
        aggregation_expression(request.aggregation)
    );
    // Unlike the post-encoding budget, this bound rejects oversized raw text
    // inside PostgreSQL, before any dimension bytes cross into the SQLx pool.
    let bounded_tail = if request.aggregation == "last" {
        ", group_cnt, CASE WHEN NOT overflow THEN \"group_latest_micros\" END AS group_latest_micros"
    } else {
        ", group_cnt"
    };
    let sql = format!(
        "WITH grouped AS MATERIALIZED ({grouped}), bounded AS (\
           SELECT *, COUNT(*) OVER () > {MAX_GROUPS} OR \
                  SUM({raw_bytes}) OVER () > {RAW_DIMENSION_BYTE_BUDGET} AS overflow \
           FROM grouped\
         ) SELECT overflow, {bounded_projection}{bounded_tail}, CASE WHEN NOT overflow THEN \"value\" END AS \"value\" \
         FROM bounded ORDER BY bounded.\"value\" DESC NULLS LAST"
    );
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::TextArray(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
        };
    }
    let rows = query.fetch_all(transaction).await.map_err(db_error)?;
    Ok(FetchOutcome::Rows(rows))
}

fn encode_groups(
    rows: Vec<sqlx::postgres::PgRow>,
    resolved: &[String],
    aggregation: &str,
) -> Result<(StatusCode, Vec<u8>), AggregateError> {
    if let Some(first) = rows.first()
        && first.try_get::<bool, _>("overflow").map_err(db_error)?
    {
        return Ok(respond(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": OVERFLOW_ISSUE}),
        ));
    }
    let timestamp_index = resolved.iter().position(|key| key == "timestamp");
    let zone = timestamp_index.map(|_| js_date_zone(None));
    let mut merged: Vec<MergedGroup> = Vec::with_capacity(rows.len());
    let mut index_by_key: std::collections::HashMap<date::MergeKey, usize> =
        std::collections::HashMap::new();
    for row in rows {
        let mut dimensions: Vec<Option<String>> = Vec::with_capacity(resolved.len());
        let mut ts_group: Option<date::TimestampGroup> = None;
        for (index, key) in resolved.iter().enumerate() {
            let column = format!("group_by_{index}");
            let value = match key.as_str() {
                "score" => row
                    .try_get::<Option<f64>, _>(column.as_str())
                    .map_err(db_error)?
                    .map(super::factory_js_text::js_number_string),
                "timestamp" => {
                    let text: Option<String> = row.try_get(column.as_str()).map_err(db_error)?;
                    let group = text.as_deref().map(date::parse_timestamp_text);
                    ts_group = group;
                    group
                }
                _ => row
                    .try_get::<Option<String>, _>(column.as_str())
                    .map_err(db_error)?
                    .filter(|text| !text.is_empty()),
            };
            dimensions.push(value);
        }
        let agg: Option<f64> = row.try_get("value").map_err(db_error)?;
        let count: i64 = row.try_get("group_cnt").map_err(db_error)?;
        let latest_micros: i64 = if aggregation == "last" {
            row.try_get("group_latest_micros").map_err(db_error)?
        } else {
            0
        };
        let key = match timestamp_index {
            Some(_) => date::merge_key(ts_group.as_ref().unwrap_or(&date::TimestampGroup::Null)),
            None => date::MergeKey::Instant(index_by_key.len() as i64),
        };
        match index_by_key.get(&key) {
            Some(&slot) => {
                let entry = &mut merged[slot];
                entry.agg_sum += agg.unwrap_or(0.0);
                entry.count += count;
                if agg.is_some() {
                    entry.score_count += count;
                }
                entry.min_value = match (entry.min_value, agg) {
                    (Some(current), Some(candidate)) => Some(current.min(candidate)),
                    (None, candidate) => candidate,
                    (current, None) => current,
                };
                entry.max_value = match (entry.max_value, agg) {
                    (Some(current), Some(candidate)) => Some(current.max(candidate)),
                    (None, candidate) => candidate,
                    (current, None) => current,
                };
                if aggregation == "last" && latest_micros >= entry.latest_micros {
                    entry.latest_micros = latest_micros;
                    entry.latest_score = agg;
                }
            }
            None => {
                index_by_key.insert(key, merged.len());
                merged.push(MergedGroup {
                    ts_group,
                    dimensions,
                    agg_sum: agg.unwrap_or(0.0),
                    count,
                    score_count: if agg.is_some() { count } else { 0 },
                    min_value: agg,
                    max_value: agg,
                    latest_micros,
                    latest_score: if aggregation == "last" { agg } else { None },
                });
            }
        }
    }
    let value_of = |group: &MergedGroup| -> Option<f64> {
        match aggregation {
            "avg" => (group.score_count > 0).then(|| group.agg_sum / group.score_count as f64),
            "last" => group.latest_score,
            "min" => group.min_value,
            "max" => group.max_value,
            _ => Some(group.agg_sum),
        }
    };
    merged.sort_by(|a, b| match (value_of(a), value_of(b)) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => y.total_cmp(&x),
    });
    let mut body = String::from("{\"groups\":[");
    for (index, group) in merged.iter().enumerate() {
        let mut dimensions_map = serde_json::Map::with_capacity(resolved.len());
        for (dim_index, key) in resolved.iter().enumerate() {
            let value = if timestamp_index == Some(dim_index) {
                match (zone, group.ts_group.as_ref()) {
                    (Some(zone), Some(ts_group)) => match date::render_group(ts_group, zone) {
                        Ok(label) => label,
                        Err(ObserverDateError::Domain(_)) => {
                            return Ok(respond(
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"error": DATE_DOMAIN}),
                            ));
                        }
                        Err(ObserverDateError::Zone(_)) => {
                            return Ok(respond(
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"error": DATE_LABEL_UNAVAILABLE}),
                            ));
                        }
                    },
                    _ => None,
                }
            } else {
                group.dimensions[dim_index].clone()
            };
            dimensions_map.insert(key.clone(), value.map(Value::String).unwrap_or(Value::Null));
        }
        let aggregate = value_of(group);
        let value = match aggregate {
            Some(number) if number.is_finite() => json!(number),
            None => json!(0.0_f64),
            Some(_) => Value::Null,
        };
        if index != 0 {
            body.push(',');
        }
        let group_json = json!({"dimensions": Value::Object(dimensions_map), "value": value});
        mastra_contracts::js_json::write_js_value(&group_json, &mut body);
        if body.len() > RESPONSE_BYTE_BUDGET - 2 {
            return Ok(respond(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": OVERFLOW_ISSUE}),
            ));
        }
    }
    body.push_str("]}");
    Ok((StatusCode::OK, body.into_bytes()))
}

struct MergedGroup {
    ts_group: Option<date::TimestampGroup>,
    dimensions: Vec<Option<String>>,
    agg_sum: f64,
    count: i64,
    score_count: i64,
    min_value: Option<f64>,
    max_value: Option<f64>,
    latest_micros: i64,
    latest_score: Option<f64>,
}

fn apply_filters(conditions: &mut Vec<String>, binds: &mut Vec<Bind>, filters: &Filters) {
    for (key, value) in &filters.eq {
        binds.push(Bind::Text(value.clone()));
        if key == "executionSource" {
            conditions.push(format!("{EXECUTION_SOURCE} = ${}::text", binds.len()));
        } else {
            conditions.push(format!("payload->>'{key}' = ${}::text", binds.len()));
        }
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
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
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

fn time_bound(
    binds: &mut Vec<Bind>,
    operator: &str,
    epoch_ms: i64,
) -> Result<String, AggregateError> {
    // Convert only the request's JavaScript Date to milliseconds. The pinned
    // score predicate compares against the unmodified stored instant, so the
    // comparison keeps PostgreSQL's stored precision and the pinned ISO date
    // domain; out-of-domain years surface a specific AggregateError message.
    binds.push(Bind::Timestamp(original_timestamp(epoch_ms)?));
    Ok(format!(
        "timestamp {operator} ${}::timestamptz",
        binds.len()
    ))
}

/// Serializes a response body through the pinned JS wire encoder so aggregate
/// numbers use JSON.stringify's shortest round-trip form and dates use the
/// Date.prototype.toString() spelling instead of Serde's default.
fn respond(status: StatusCode, value: Value) -> (StatusCode, Vec<u8>) {
    let mut body = String::new();
    mastra_contracts::js_json::write_js_value(&value, &mut body);
    (status, body.into_bytes())
}

fn db_error(error: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "score",
        source: error,
    }
}
