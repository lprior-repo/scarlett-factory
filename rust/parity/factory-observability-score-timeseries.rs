//! Native POST score bucketing over local score rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js:475-483 getScoreTimeSeriesArgsSchema
//! with scoresFilterSchema + commonFilterFields, pg index.js:21013-21061
//! getScoreTimeSeries, bucketSql index.js:19956, aggregationSql index.js:19975,
//! resolveGroupBy index.js:19992, collectSeriesByDimensions index.js:20085,
//! seriesNameFromDimensions index.js:20029, server adapter runRoutePipeline
//! server-adapter-BiJgaEVB.js:1846 with formatZodError error.js:94,
//! observability-new-endpoints-B8cU0TgV.js:1061-1073): the body is a zod object with
//! required `scorerId` string, required `interval` enum (1m|5m|15m|1h|1d), required
//! `aggregation` enum (sum|avg|min|max|count|count_distinct|last), optional
//! `scoreSource` string, optional `filters` (common filter fields plus nested
//! scorerId union, scoreSource, metadata record, deprecated source), and optional
//! `groupBy` string array with at least one item. Unknown keys are stripped. The
//! response is `{series}`: grouped rows become one series per distinct dimension
//! tuple in first-seen order with the pinned joined name, ungrouped rows become a
//! single series named `scorerId|scoreSource` when scoreSource is truthy and
//! `scorerId` otherwise; points carry the UTC-floored bucket timestamp and the
//! aggregation value defaulting to 0 when null. `count_distinct` takes the pinned
//! default SUM arm. The pinned latest-version predicate keeps only the newest row
//! per score id; native writers use that score id as the primary key and store
//! only its current row, so the native query omits it. The local/local baseline is
//! ANDed with every condition, so explicit scope filters never widen access.
//! Validation issues follow zod shape order (scorerId, scoreSource, interval,
//! aggregation, filters, groupBy); malformed JSON reports the raw parse message
//! under field `body`; a whitespace-only body and a non-object root report field
//! `root`.
//!
//! Timestamp bounds coerce through the shared landed observability_date_input::coerce
//! (pinned `z.coerce.date()` ≡ `new Date(value)`, including array join and
//! object-shape issues) and compare the raw timestamp column against the exact
//! bound with the pinned operators (`>=`/`>` start, `<=`/`<` end), matching the
//! landed score aggregate rather than the numeric aggregate's half-open
//! millisecond shift. Legacy `source` values project through COALESCE for both
//! executionSource and scoreSource comparisons, matching the pinned writer
//! promotion and the landed numeric aggregate projection. The 100k-point bound is
//! a native resource guard surfaced as a deterministic 503 failure after valid
//! schema.
//!
//! After body validation the pinned dispatch merges `{...queryParams, ...body}` and
//! pickParams projects the schema keys without revalidation. Body wins per key;
//! only optional `scoreSource` falls back to a raw query value (repeated query
//! values become one PostgreSQL array literal in the inferred text parameter).
//! Query `filters` never becomes structured scope: the pinned applyScoreFilters
//! reads properties off the stringified or array value and finds none. `interval`
//! and `aggregation` are zod-required and always present from the body. A query
//! `groupBy` survives the merge as a raw string; the pinned handler calls
//! `groupBy.map` on it and throws, surfacing the TypeError message verbatim.
//!
//! The time series query runs on a freshly acquired connection marked close-on-drop
//! before BEGIN. When the request deadline drops the begin future after PostgreSQL
//! accepted BEGIN but before SQLx observed ReadyForQuery, transaction depth stays 0
//! and the rollback guard queues nothing; the mark guarantees the socket is closed
//! instead of rejoining the pool with an open transaction (sqlx-postgres 0.8.6
//! transaction.rs begin). A confirmed rollback hands the socket back explicitly via
//! PoolConnection::return_to_pool, which bypasses the mark.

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
/// Bounded total output: at most this many series points (buckets x grouped
/// series). The query LIMITs rows to budget + 1 and fetch fails explicitly
/// with a 503 resource failure on excess rather than truncating.
const MAX_TOTAL_POINTS: usize = 100_000;
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const UNION_ISSUE: &str = "Invalid input";
const GROUP_BY_TYPE_ISSUE: &str = "Invalid input: expected array, received";
const GROUP_BY_MIN_ISSUE: &str = "Too small: expected array to have >=1 items";

/// Intervals accepted by the pinned enum, in schema order.
const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];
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
/// Typed groupBy columns in pinned SCORE_TYPED_COLUMNS membership order:
/// SCORE_EVENT_COLUMNS minus bigserial/jsonb/text[]/xid8 keys plus the all-text
/// COMMON_CONTEXT_COLUMNS (pg index.js:17947, 17440, 18124). `timestamp` and
/// `score` resolve to the native typed column/cast; every other key reads its
/// payload field.
const TYPED_GROUP_BY_KEYS: [&str; 33] = [
    "scoreId",
    "timestamp",
    "scorerId",
    "scorerVersion",
    "scoreSource",
    "score",
    "reason",
    "scoreTraceId",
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
];

/// Handle `POST /api/observability/scores/timeseries`. The dispatch glue already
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
    // Pinned handler order: the merged raw query `groupBy` string reaches
    // resolveGroupBy, whose `.map` call throws the pinned TypeError before any
    // storage work; typed keys resolve or throw the pinned column message.
    if request.query_group_by.is_some() {
        return Err(AggregateError::PinnedStorage(
            "groupBy.map is not a function".to_owned(),
        ));
    }
    let resolved = resolve_group_by(&request.group_by)?;
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Score time series is busy"})),
        ));
    };
    // Encode after the transaction closes and before the admission permit is
    // released: the point cap bounds the raw body, and js_json applies the same
    // JavaScript number semantics as the landed scalar route.
    let (status, payload) =
        tokio::time::timeout(QUERY_DEADLINE, timeseries(pool, &request, &resolved))
            .await
            .map_err(|_| AggregateError::Deadline("timeseries"))??;
    Ok((status, encode(&payload)))
}

/// Pinned dispatch merge `{...queryParams, ...body}` with pickParams projection:
/// body wins per key and only the optional `scoreSource` falls back to the query
/// string. Query `filters` stays inert because the pinned applyScoreFilters reads
/// properties off the raw string/array value and finds none; `scorerId`,
/// `interval`, and `aggregation` are zod-required and always present from the
/// body. A query `groupBy` survives as the raw first value (hono query semantics)
/// and reaches the pinned `.map` throw. Shared `factory_hono_query::project`
/// reproduces pinned normalizeQueryParams semantics: repeated plain keys keep
/// every value, and bracket children are JSON-stringified only when the plain key
/// is absent.
fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    if request.score_source.is_none() {
        let projection = super::factory_hono_query::project(query, &["scoreSource"]);
        if let Some(values) = projection.get("scoreSource") {
            request.score_source = Some(match values.as_slice() {
                [value] => value.clone(),
                _ => super::factory_hono_query::pg_array_text(values),
            });
        }
    }
    if request.group_by.is_empty() {
        let projection = super::factory_hono_query::project(query, &["groupBy"]);
        if let Some(values) = projection.get("groupBy") {
            if values.len() > 1 {
                // Pinned normalizeQueryParams keeps repeated plain keys as an
                // array; pickParams never revalidates it, so the merged array
                // feeds resolveGroupBy directly.
                request.group_by = values.clone();
            } else if let Some(first) = values.first() {
                // A single raw string value reaches the pinned `.map` throw.
                request.query_group_by = Some(first.clone());
            }
        }
    }
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    interval: &'static str,
    aggregation: &'static str,
    filters: Option<Filters>,
    group_by: Vec<String>,
    query_group_by: Option<String>,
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

/// Validates in pinned getScoreTimeSeriesArgsSchema shape order so issue emission
/// matches zod: scorerId, scoreSource, interval, aggregation, filters, groupBy.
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
    // Pinned groupBySchema = z.array(z.string()).min(1): the array-level min(1)
    // issue precedes item issues; each item is checked type in input order.
    let mut group_by: Vec<String> = Vec::new();
    match root.get("groupBy") {
        Some(Value::Array(items)) => {
            if items.is_empty() {
                issues.push(("groupBy".to_owned(), GROUP_BY_MIN_ISSUE.to_owned()));
            }
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(key) => group_by.push(key.clone()),
                    other => issues.push((
                        format!("groupBy.{index}"),
                        string_issue_message(Some(other)),
                    )),
                }
            }
        }
        None => {}
        Some(other) => issues.push((
            "groupBy".to_owned(),
            format!("{GROUP_BY_TYPE_ISSUE} {}", json_type_name(other)),
        )),
    }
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
        interval,
        aggregation,
        filters,
        group_by,
        query_group_by: None,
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

struct ResolvedDim {
    key: String,
    expression: String,
}

/// Pinned resolveGroupBy for scores (pg index.js:19992): typed keys resolve to
/// their column expression; every non-typed key throws the pinned column message
/// because the scores signal has no labels column. The excluded set has no
/// overlap with the typed set, so membership alone decides.
fn resolve_group_by(group_by: &[String]) -> Result<Vec<ResolvedDim>, AggregateError> {
    group_by
        .iter()
        .map(|key| {
            if static_member(&TYPED_GROUP_BY_KEYS, key).is_none() {
                return Err(AggregateError::PinnedStorage(format!(
                    "Invalid groupBy column(s): {key}"
                )));
            }
            Ok(ResolvedDim {
                key: key.clone(),
                expression: group_by_expression(key),
            })
        })
        .collect()
}

/// Typed dimension projection: `timestamp` is the real column, `score` casts to
/// double precision for the pinned dimension semantics, and every other typed
/// column reads its payload field (native rows store the typed columns inside
/// the payload, matching the landed equality filters).
fn group_by_expression(key: &str) -> String {
    match key {
        "timestamp" => "timestamp".to_owned(),
        "score" => "(payload->>'score')::double precision".to_owned(),
        _ => format!("payload->>'{key}'"),
    }
}

/// Pinned aggregationSql (pg index.js:19975) over the native score measure; the
/// pinned default arm (which also serves `count_distinct`) is SUM.
fn aggregation_expression(aggregation: &str) -> String {
    let measure = "(payload->>'score')::double precision";
    match aggregation {
        "avg" => format!("AVG({measure})"),
        "min" => format!("MIN({measure})"),
        "max" => format!("MAX({measure})"),
        "count" => format!("COUNT({measure})::double precision"),
        "last" => format!("(array_agg({measure} ORDER BY timestamp DESC))[1]"),
        _ => format!("SUM({measure})"),
    }
}

async fn timeseries(
    pool: &PgPool,
    request: &Validated,
    resolved: &[ResolvedDim],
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
                tracing::warn!(%finalize_error, "Score time series transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
    resolved: &[ResolvedDim],
) -> Result<(StatusCode, Value), AggregateError> {
    let mut binds = Vec::new();
    let sql = time_series_select(request, resolved, &mut binds)?;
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
    // Bounded output: the query already LIMITed rows to budget + 1. Detect
    // excess explicitly with a 503 resource failure instead of truncating.
    if rows.len() > MAX_TOTAL_POINTS {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Score time series result exceeds the response budget"}),
        ));
    }
    // Pinned collectSeriesByDimensions: one series per distinct dimension tuple
    // in first-seen row order, points appended in row order (SQL ORDER BY
    // bucket), value defaulting to 0 when the aggregate is null. The ungrouped
    // path is a single series named by the pinned truthy gate.
    let mut series: indexmap::IndexMap<String, (String, Vec<Value>)> = indexmap::IndexMap::new();
    for row in &rows {
        let bucket: DateTime<Utc> = row.try_get("bucket").map_err(db_error)?;
        let value = row
            .try_get::<Option<f64>, _>("value")
            .map_err(db_error)?
            .unwrap_or(0.0);
        let point = json!({
            "timestamp": bucket.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            "value": finite_or_null(Some(value)),
        });
        let (key, name) = if resolved.is_empty() {
            (String::new(), ungrouped_name(request))
        } else {
            let mut dim_values = Vec::with_capacity(resolved.len());
            let mut name_parts = Vec::with_capacity(resolved.len());
            for (index, dim) in resolved.iter().enumerate() {
                let (dim_key, name_part) = dimension_value(row, index, dim).map_err(db_error)?;
                dim_values.push(dim_key);
                name_parts.push(name_part);
            }
            // Pinned series key: JSON.stringify of the raw dimension values.
            let key = serde_json::to_string(&dim_values)
                .map_err(|error| db_error(sqlx::Error::Protocol(error.to_string())))?;
            (key, name_parts.join("|"))
        };
        let entry = series.entry(key).or_insert_with(|| (name, Vec::new()));
        entry.1.push(point);
    }
    let payload = json!({"series": series
        .into_values()
        .map(|(name, points)| json!({"name": name, "points": points}))
        .collect::<Vec<_>>()});
    Ok((StatusCode::OK, payload))
}

/// Pinned ungrouped series name: `scoreSource ? `${scorerId}|${scoreSource}` :
/// scorerId` with the truthiness gate on the resolved source.
fn ungrouped_name(request: &Validated) -> String {
    match request
        .score_source
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        Some(score_source) => format!("{}|{score_source}", request.scorer_id),
        None => request.scorer_id.clone(),
    }
}

/// Pinned dimensionsFromRow semantics per typed column: null and empty string
/// normalize to null; timestamps stringify through the JavaScript Date format,
/// scores through the JavaScript number format, and text stays verbatim. The
/// name part feeds seriesNameFromDimensions, which joins with "|".
fn dimension_value(
    row: &sqlx::postgres::PgRow,
    index: usize,
    dim: &ResolvedDim,
) -> Result<(Value, String), sqlx::Error> {
    let alias = format!("group_by_{index}");
    match dim.key.as_str() {
        "timestamp" => {
            let moment: DateTime<Utc> = row.try_get(&alias)?;
            Ok((
                Value::String(moment.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()),
                moment
                    .format("%a %b %d %Y %H:%M:%S GMT+0000 (UTC)")
                    .to_string(),
            ))
        }
        "score" => match row.try_get::<Option<f64>, _>(&alias)? {
            Some(value) => Ok((json!(value), js_number_string(value))),
            None => Ok((Value::Null, String::new())),
        },
        _ => match row.try_get::<Option<String>, _>(&alias)? {
            Some(text) if !text.is_empty() => Ok((Value::String(text.clone()), text)),
            _ => Ok((Value::Null, String::new())),
        },
    }
}

/// JavaScript Number.prototype.toString semantics for the pinned dimension
/// name (integral doubles without a trailing `.0`, exponent form otherwise).
fn js_number_string(value: f64) -> String {
    let mut buffer = String::new();
    mastra_contracts::js_json::write_js_value(&json!(value), &mut buffer);
    buffer
}

/// Pinned getScoreTimeSeries SQL (pg index.js:21013-21061): bucket expression,
/// optional typed dimension projections, and the aggregation over the score
/// measure, grouped and ordered by bucket. The pinned latest-version predicate
/// is omitted because native writers store only the current row per score id.
fn time_series_select(
    request: &Validated,
    resolved: &[ResolvedDim],
    binds: &mut Vec<Bind>,
) -> Result<String, AggregateError> {
    let filters = request.filters.as_ref();
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        MEASURE_GATE.to_owned(),
    ];
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    // Pinned pushScoreIdentity: scoreSource compares only when defined (not
    // truthiness-gated here; the ungrouped name gate above is separate).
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
    let mut select = format!("SELECT {bucket} AS bucket");
    let mut group_by = String::from("GROUP BY bucket");
    for (index, dim) in resolved.iter().enumerate() {
        select.push_str(&format!(", {} AS group_by_{index}", dim.expression));
        group_by.push_str(&format!(", group_by_{index}"));
    }
    select.push_str(&format!(
        ", {} AS \"value\"",
        aggregation_expression(request.aggregation)
    ));
    Ok(format!(
        "{select} FROM {TABLE} WHERE {} {group_by} ORDER BY bucket LIMIT {}",
        conditions.join(" AND "),
        MAX_TOTAL_POINTS + 1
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
        Some(ScorerFilter::Multiple(ids)) => {
            // The top-level scorer identity already requires equality with a
            // single scorer, so use one array bind for the nested constraint.
            // An empty array binds ANY('{}') and matches nothing, exactly like
            // the pinned pushEq array arm.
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
        signal: "timeseries",
        source,
    }
}
