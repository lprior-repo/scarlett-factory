//! Native POST percentile bucketing over local score rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js:490-503 getScorePercentilesArgsSchema
//! with scoresFilterSchema + commonFilterFields, pg index.js:21067-21086
//! getScorePercentiles, bucketSql index.js:19956, percentileSelectSql index.js:20068,
//! percentileSeriesFromRows index.js:20071, bucketDate index.js:20062, server adapter
//! parseRouteBody server-adapter-BiJgaEVB.js:1628 with formatZodError error.js:94,
//! observability-new-endpoints-B8cU0TgV.js:1075-1089): the body is a zod object with
//! required `scorerId` string, required `percentiles` array of numbers in [0,1] with at
//! least one item, required `interval` enum (1m|5m|15m|1h|1d), optional `scoreSource`
//! string, and optional `filters` (common filter fields plus nested scorerId union,
//! scoreSource, metadata record, deprecated source). Unknown keys are stripped. The
//! response is `{series}`, one series per requested percentile in input order, each with
//! `points` ordered by UTC-floored bucket ascending and `value` defaulting to 0 when the
//! bucket percentile is null. The pinned latest-version predicate keeps only the newest
//! row per score id; native writers use that score id as the primary key and store only
//! its current row, so the native query omits it. The local/local baseline is ANDed with
//! every condition, so explicit scope filters never widen access. Validation issues
//! follow zod shape order (scorerId, scoreSource, percentiles, interval, filters);
//! malformed JSON reports the raw parse message under field `body`; a whitespace-only
//! body and a non-object root report field `root`.
//!
//! Timestamp bounds coerce through the shared landed observability_date_input::coerce
//! (pinned `z.coerce.date()` ≡ `new Date(value)`, including array join and
//! object-shape issues) and compare the raw timestamp column against the exact
//! bound with the pinned operators (`>=`/`>` start, `<=`/`<` end), matching the
//! landed score aggregate rather than the numeric aggregate's half-open
//! millisecond shift. Legacy `source` values project through COALESCE for both
//! executionSource and scoreSource comparisons, matching the pinned writer
//! promotion and the landed numeric aggregate projection. The 4096-percentile and
//! 100k-point bounds are native resource guards surfaced as deterministic 503
//! failures after valid schema.
//!
//! After body validation the pinned dispatch merges `{...queryParams, ...body}` and
//! pickParams projects the five schema keys without revalidation. Body wins per key;
//! only optional `scoreSource` falls back to a raw query value (repeated query values
//! become one PostgreSQL array literal in the inferred text parameter). Query `filters`
//! never becomes structured scope: the pinned applyScoreFilters reads properties off the
//! stringified or array value and finds none. `percentiles` and `interval` are
//! zod-required and always present from the body.
//!
//! The percentile query runs on a freshly acquired connection marked close-on-drop
//! before BEGIN. When the request deadline drops the begin future after PostgreSQL
//! accepted BEGIN but before SQLx observed ReadyForQuery, transaction depth stays 0 and
//! the rollback guard queues nothing; the mark guarantees the socket is closed instead of
//! rejoining the pool with an open transaction (sqlx-postgres 0.8.6 transaction.rs begin).
//! A confirmed rollback hands the socket back explicitly via PoolConnection::return_to_pool,
//! which bypasses the mark.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::observability_date_input::coerce;
use super::observability_numeric_aggregate::{AggregateError, original_timestamp};

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const MEASURE_GATE: &str = "jsonb_typeof(payload->'score')='number'";
/// Pinned writers promote the deprecated `source` field onto the typed source
/// columns (pg helpers.ts commonContextToRow/scoreRecordToRow), so score routes
/// compare the same projection and legacy rows carrying only `source` match the
/// filters that target the promoted field (landed numeric aggregate parity).
const EXECUTION_SOURCE_PROJECTION: &str =
    "COALESCE(payload->>'executionSource', payload->>'source')";
const SCORE_SOURCE_PROJECTION: &str = "COALESCE(payload->>'scoreSource', payload->>'source')";
/// Native resource bound: caps the ordered-set aggregate count per request so a
/// pathological body cannot explode the plan. Pinned zod imposes no cap; after
/// valid schema this guard surfaces as a deterministic 503 resource failure,
/// never a fake 400 input-validation issue and never silent truncation.
const MAX_PERCENTILES: usize = 4096;
/// Bounded total output: at most this many series points (buckets x percentiles).
/// The query LIMITs bucket rows to budget/percentiles and fetch fails explicitly
/// with a 503 resource failure on excess rather than truncating.
const MAX_TOTAL_POINTS: usize = 100_000;
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const UNION_ISSUE: &str = "Invalid input";

/// Intervals accepted by the pinned enum, in schema order.
const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];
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

/// Handle `POST /api/observability/scores/percentiles`. The dispatch glue already
/// applied the 262_144-byte body cap and captured the raw content type and query
/// string; validation runs before the local gate so a disabled store still reports
/// pinned 400 issues, then yields the pinned 501 domain-unavailable body.
pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, String), AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok((status, encode(&payload)));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, payload)) => return Ok((status, encode(&payload))),
    };
    apply_query_fallbacks(&mut request, query);
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            encode(&json!({"error": DOMAIN_UNAVAILABLE})),
        ));
    }
    // Resource guard after valid schema: pinned zod imposes no percentile-count
    // cap, so the native bound is an explicit 503 resource failure rather than a
    // fabricated 400 input issue.
    if request.percentiles.len() > MAX_PERCENTILES {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(
                &json!({"error":"Score percentiles resource limit exceeded: too many percentiles"}),
            ),
        ));
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Score percentiles is busy"})),
        ));
    };
    // Encode after the transaction closes and before the admission permit is
    // released: the point cap bounds the raw body, and js_json applies the same
    // JavaScript number semantics as the landed scalar route.
    let (status, payload) = tokio::time::timeout(QUERY_DEADLINE, percentiles(pool, &request))
        .await
        .map_err(|_| AggregateError::Deadline("percentiles"))??;
    Ok((status, encode(&payload)))
}

/// Pinned dispatch merge `{...queryParams, ...body}` with pickParams projection:
/// body wins per key and only the optional `scoreSource` falls back to the query
/// string. Query `filters` stays inert because the pinned applyScoreFilters reads
/// properties off the raw string/array value and finds none; `scorerId`,
/// `percentiles`, and `interval` are zod-required and always present from the body.
/// Shared `factory_hono_query::project` reproduces pinned normalizeQueryParams
/// semantics: repeated plain keys keep every value, and bracket children are
/// JSON-stringified only when the plain key is absent.
fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    if request.score_source.is_some() {
        return;
    }
    let projection = super::factory_hono_query::project(query, &["scoreSource"]);
    let Some(values) = projection.get("scoreSource") else {
        return;
    };
    request.score_source = Some(match values.as_slice() {
        [value] => value.clone(),
        _ => super::factory_hono_query::pg_array_text(values),
    });
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    percentiles: Vec<f64>,
    interval: &'static str,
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

/// Validates in pinned getScorePercentilesArgsSchema shape order so issue emission
/// matches zod: scorerId, scoreSource, percentiles, interval, filters.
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
    // Pinned percentilesSchema = z.array(z.number().min(0).max(1)).min(1). The
    // array-level min(1) issue precedes item issues; each item is checked type,
    // then min, then max, in input order.
    let mut percentiles: Vec<f64> = Vec::new();
    match root.get("percentiles") {
        Some(Value::Array(items)) => {
            if items.is_empty() {
                issues.push((
                    "percentiles".to_owned(),
                    "Too small: expected array to have >=1 items".to_owned(),
                ));
            }
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::Number(number) => {
                        let field = format!("percentiles.{index}");
                        match number.as_f64() {
                            Some(value) if value < 0.0 => issues
                                .push((field, "Too small: expected number to be >=0".to_owned())),
                            Some(value) if value > 1.0 => issues
                                .push((field, "Too big: expected number to be <=1".to_owned())),
                            Some(value) => percentiles.push(value),
                            None => issues.push((
                                field,
                                "Invalid input: expected number, received number".to_owned(),
                            )),
                        }
                    }
                    other => issues.push((
                        format!("percentiles.{index}"),
                        format!(
                            "Invalid input: expected number, received {}",
                            json_type_name(other)
                        ),
                    )),
                }
            }
        }
        None => issues.push((
            "percentiles".to_owned(),
            "Invalid input: expected array, received undefined".to_owned(),
        )),
        Some(other) => issues.push((
            "percentiles".to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                json_type_name(other)
            ),
        )),
    }
    let interval = match root.get("interval").and_then(Value::as_str) {
        Some(name) => match static_member(&INTERVALS, name) {
            Some(static_name) => static_name,
            None => {
                issues.push(("interval".to_owned(), INTERVAL_ISSUE.to_owned()));
                "1h"
            }
        },
        None => {
            issues.push(("interval".to_owned(), INTERVAL_ISSUE.to_owned()));
            "1h"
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
        percentiles,
        interval,
        filters,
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

/// Shared landed date coercion (pinned `z.coerce.date()` ≡ `new Date(value)`):
/// array join semantics, object-shape issues, TimeClip range, and the V8
/// fallback grammar all come from observability_date_input, so every score and
/// numeric route reports identical date issues.
fn coerce_epoch_ms(
    value: Option<&Value>,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<i64> {
    match coerce(value?) {
        Ok(epoch_ms) => Some(epoch_ms),
        Err(message) => {
            issues.push((field.to_owned(), message.to_owned()));
            None
        }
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
    Json(Value),
    PercentileArray(Vec<f64>),
}

/// Pinned INTERVAL_SECONDS (pg index.js:19939) with the `?? 3600` default arm;
/// zod guarantees a valid enum member before this runs.
fn interval_seconds(interval: &str) -> i64 {
    match interval {
        "1m" => 60,
        "5m" => 300,
        "15m" => 900,
        "1h" => 3600,
        "1d" => 86400,
        _ => 3600,
    }
}

/// Pinned bucketSql (pg index.js:19956): UTC floor to the interval boundary.
fn bucket_expression(seconds: i64) -> String {
    format!("to_timestamp(floor(extract(epoch FROM timestamp) / {seconds}) * {seconds})")
}

async fn percentiles(
    pool: &PgPool,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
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
        fetch(&mut transaction, request).await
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
                tracing::warn!(%finalize_error, "Score percentiles transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
    let mut binds = Vec::new();
    let sql = percentile_select(request, &mut binds)?;
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::TextArray(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
            Bind::PercentileArray(value) => query.bind(value),
        };
    }
    let rows = query.fetch_all(transaction).await.map_err(db_error)?;
    // Bounded output: the query already LIMITed bucket rows to budget/percentiles +
    // 1. Detect excess explicitly with a 503 resource failure instead of
    // truncating the series.
    let max_buckets = MAX_TOTAL_POINTS / request.percentiles.len().max(1);
    if rows.len() > max_buckets {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Score percentiles result exceeds the response budget"}),
        ));
    }
    // Pinned percentileSeriesFromRows: one series per percentile in input order,
    // points ordered by bucket ascending (SQL ORDER BY bucket), value defaulting
    // to 0 when the bucket percentile is null. The single float8[] column carries
    // each bucket's percentile values in input order, so duplicates and order are
    // preserved without dynamic per-percentile columns.
    let mut buckets = Vec::with_capacity(rows.len());
    for row in &rows {
        let bucket: DateTime<Utc> = row.try_get("bucket").map_err(db_error)?;
        let values: Vec<Option<f64>> = row.try_get("values").map_err(db_error)?;
        buckets.push((bucket.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(), values));
    }
    let mut series = Vec::with_capacity(request.percentiles.len());
    for (index, percentile) in request.percentiles.iter().enumerate() {
        let mut points = Vec::with_capacity(buckets.len());
        for (bucket, values) in &buckets {
            let value = values.get(index).copied().flatten().unwrap_or(0.0);
            points.push(json!({
                "timestamp": bucket,
                "value": finite_or_null(Some(value)),
            }));
        }
        series.push(json!({"percentile": finite_or_null(Some(*percentile)), "points": points}));
    }
    Ok((StatusCode::OK, json!({"series": series})))
}

/// Pinned getScorePercentiles SQL (pg index.js:21067-21086): bucket expression plus
/// one percentile_cont ordered by the score measure per requested percentile,
/// grouped and ordered by bucket. The pinned latest-version predicate is omitted
/// because native writers store only the current row per score id.
fn percentile_select(request: &Validated, binds: &mut Vec<Bind>) -> Result<String, AggregateError> {
    let filters = request.filters.as_ref();
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        MEASURE_GATE.to_owned(),
    ];
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    if let Some(value) = &request.score_source {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!(
            "{SCORE_SOURCE_PROJECTION} = ${}::text",
            binds.len()
        ));
    }
    if let Some(filters) = filters {
        if let Some(start_ms) = filters.start_ms {
            conditions.push(time_bound(binds, start_ms, filters.start_exclusive, true)?);
        }
        if let Some(end_ms) = filters.end_ms {
            conditions.push(time_bound(binds, end_ms, filters.end_exclusive, false)?);
        }
        apply_filters(&mut conditions, binds, filters);
    }
    let seconds = interval_seconds(request.interval);
    let bucket = bucket_expression(seconds);
    // Single ordered-set invocation with one vector bind: percentile_cont(float8[])
    // returns one array per bucket in input order, preserving duplicates and order,
    // with no per-percentile SQL columns. Verified against local PostgreSQL.
    let percentile_bind = binds.len() + 1;
    binds.push(Bind::PercentileArray(request.percentiles.clone()));
    // Bounded output: at most budget/percentiles bucket rows; fetch detects excess
    // and fails explicitly rather than truncating.
    let max_buckets = MAX_TOTAL_POINTS / request.percentiles.len().max(1);
    Ok(format!(
        "SELECT {bucket} AS bucket, percentile_cont(${percentile_bind}::float8[]) WITHIN GROUP (ORDER BY (payload->>'score')::double precision) AS \"values\" FROM {TABLE} WHERE {} GROUP BY bucket ORDER BY bucket LIMIT {}",
        conditions.join(" AND "),
        max_buckets + 1
    ))
}

fn apply_filters(conditions: &mut Vec<String>, binds: &mut Vec<Bind>, filters: &Filters) {
    for (key, value) in &filters.eq {
        binds.push(Bind::Text(value.clone()));
        let column = if key == "executionSource" {
            EXECUTION_SOURCE_PROJECTION.to_owned()
        } else {
            format!("payload->>'{key}'")
        };
        conditions.push(format!("{column} = ${}::text", binds.len()));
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
        conditions.push(format!(
            "{SCORE_SOURCE_PROJECTION} = ${}::text",
            binds.len()
        ));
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

/// Pinned applyCommonFilters compares the raw timestamp column against the exact
/// coerced bound with direct operators (`>=`/`>` start, `<=`/`<` end), so score
/// routes share one membership semantics at sub-millisecond precision. Years
/// outside the pinned ISO domain surface the shared original_timestamp public
/// message instead of binding a truncated instant (landed scalar parity).
fn time_bound(
    binds: &mut Vec<Bind>,
    epoch_ms: i64,
    exclusive: bool,
    is_start: bool,
) -> Result<String, AggregateError> {
    let operator = match (is_start, exclusive) {
        (true, false) => ">=",
        (true, true) => ">",
        (false, false) => "<=",
        (false, true) => "<",
    };
    // Convert only the request's JavaScript Date to milliseconds. The pinned
    // score predicate compares against the unmodified PostgreSQL instant.
    binds.push(Bind::Timestamp(original_timestamp(epoch_ms)?));
    Ok(format!(
        "timestamp {operator} ${}::timestamptz",
        binds.len()
    ))
}

/// Non-finite scores drop to null; js_json applies the JavaScript number
/// semantics at encode time (integral doubles without a trailing `.0`).
fn finite_or_null(value: Option<f64>) -> Value {
    value
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

/// Encodes with the same JavaScript number encoder as the landed scalar route.
fn encode(payload: &Value) -> String {
    let mut body = String::new();
    mastra_contracts::js_json::write_js_value(payload, &mut body);
    body
}

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "percentiles",
        source,
    }
}
