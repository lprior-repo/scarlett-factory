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
//! predicate keeps only the newest row per score id. Native writers use that
//! score id as the primary key and store only its current row. The local/local
//! baseline is ANDed with every condition, so explicit scope filters never widen
//! access. Validation issues follow zod shape order; malformed JSON reports the
//! raw parse message under field `body`; a whitespace-only body and a
//! non-object root report field `root`.
//!
//! Media dispatch mirrors the pinned getParams (deployer dist/server/index.js:
//! 3761-3800): case-sensitive substring checks on the raw content type, multipart
//! first, then application/json behind a trim-nonempty gate. Every other or
//! missing content type leaves the body undefined, which pinned parseRouteBody
//! turns into the root "expected object, received undefined" issue; native JSON
//! parsing regardless of content type was the prior divergence. Multipart parts
//! follow pinned parseFormData (index.js:3803-3818): unsafe keys skipped, file
//! parts become non-string sentinels so zod string checks fail like they fail on
//! Buffers, string parts JSON.parse with a raw-string fallback. A multipart parse
//! failure whose message contains "size" propagates to the 500 channel like the
//! pinned rethrow; other failures report field `body`.
//!
//! After body validation the pinned dispatch merges `{...queryParams, ...body}`
//! (index.js:3989-4000) and pickParams projects the five schema keys without
//! revalidation. Body wins per key; `scoreSource` and `comparePeriod` fall back
//! to raw query values (comparePeriod is never enum-checked on the query path —
//! unknown strings hit the pinned shiftRange default arm). Repeated plain keys
//! stay arrays: a repeated `scoreSource` binds as a text array where PostgreSQL
//! has no text = text[] operator, reproducing the pinned 42883 failure as 500.
//! Query `filters` never becomes structured scope: the pinned applyScoreFilters
//! reads properties off the stringified or array value and finds none.
//!
//! The aggregate runs on a freshly acquired connection marked close-on-drop
//! before BEGIN. When the request deadline drops the begin future after
//! PostgreSQL accepted BEGIN but before SQLx observed ReadyForQuery, transaction
//! depth stays 0 and the rollback guard queues nothing; the mark guarantees the
//! socket is closed instead of rejoining the pool with an open transaction
//! (sqlx-postgres 0.8.6 transaction.rs begin). A confirmed rollback hands the
//! socket back explicitly via PoolConnection::return_to_pool, which bypasses the
//! mark.

use axum::{body::Bytes, http::StatusCode};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

const DATE_LIMIT_MS: i64 = 8_640_000_000_000_000;
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const STATEMENT_TIMEOUT_SQL: &str = "SET LOCAL statement_timeout = '4s'";
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const MEASURE_GATE: &str = "jsonb_typeof(payload->'score')='number'";
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const COMPARE_PERIOD_ISSUE: &str =
    "Invalid option: expected one of \"previous_period\"|\"previous_day\"|\"previous_week\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DATE_ISSUE: &str = "Invalid input: expected date, received Date";
const UNION_ISSUE: &str = "Invalid input";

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
/// applied the 262_144-byte body cap and captured the raw content type and query
/// string; validation runs before the local gate so a disabled store still
/// reports pinned 400 issues, then yields the pinned 501 domain-unavailable body.
pub(super) async fn handle(
    pool: &PgPool,
    content_type: Option<&str>,
    query: Option<&str>,
    body: &[u8],
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let mut request = match decode_media(content_type, body).await {
        MediaBody::Undefined => return Ok(root_issue("undefined")),
        MediaBody::Failed(message) => return Ok(body_issue(message)),
        MediaBody::FailedSize(message) => return Err(message),
        MediaBody::Parsed(parsed) => match parsed {
            Value::Object(root) => match validate_body(&root) {
                Ok(request) => request,
                Err(response) => return Ok(response),
            },
            other => return Ok(root_issue(json_type_name(&other))),
        },
    };
    apply_query_fallbacks(&mut request, query);
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Score aggregate is busy"}),
        ));
    };
    tokio::time::timeout(QUERY_DEADLINE, aggregate(pool, &request))
        .await
        .map_err(|_| "score aggregate deadline elapsed".to_owned())?
}

enum MediaBody {
    Parsed(Value),
    Undefined,
    Failed(String),
    /// A multipart failure whose message contains "size": pinned rethrows it
    /// (deployer index.js:3776) and the dispatch surfaces the failure as 500.
    FailedSize(String),
}

/// Mirrors the pinned getParams content-type dispatch (deployer
/// dist/server/index.js:3761-3800): case-sensitive substring checks on the raw
/// header value, multipart first, then application/json behind a trim-nonempty
/// gate. Any other or missing content type leaves the body undefined.
async fn decode_media(content_type: Option<&str>, body: &[u8]) -> MediaBody {
    let content_type = content_type.unwrap_or("");
    if content_type.contains("multipart/form-data") {
        return match multipart_object(content_type, body).await {
            Ok(parsed) => MediaBody::Parsed(parsed),
            Err(message) if message.to_lowercase().contains("size") => {
                MediaBody::FailedSize(message)
            }
            Err(message) => MediaBody::Failed(message),
        };
    }
    if content_type.contains("application/json") && !body.iter().all(u8::is_ascii_whitespace) {
        return match serde_json::from_slice::<Value>(body) {
            Ok(parsed) => MediaBody::Parsed(parsed),
            Err(_) => MediaBody::Failed(
                json_parse_error(&String::from_utf8_lossy(body))
                    .unwrap_or_else(|| "Invalid JSON in request body".to_owned()),
            ),
        };
    }
    MediaBody::Undefined
}

async fn multipart_object(content_type: &str, body: &[u8]) -> Result<Value, String> {
    let boundary = multer::parse_boundary(content_type).map_err(|error| error.to_string())?;
    let stream = futures_util::stream::once(async move {
        Ok::<Bytes, std::io::Error>(Bytes::from(body.to_vec()))
    });
    let mut multipart = multer::Multipart::new(stream, boundary);
    let mut fields = serde_json::Map::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| error.to_string())?
    {
        let name = match field.name() {
            Some(name) if is_safe_object_key(name) => name.to_owned(),
            _ => continue,
        };
        let value = if field.file_name().is_some() {
            // Pinned turns File parts into Buffers; zod string checks then fail
            // with "received object", which an empty object reproduces.
            Value::Object(serde_json::Map::new())
        } else {
            let bytes = field.bytes().await.map_err(|error| error.to_string())?;
            let text = String::from_utf8_lossy(&bytes);
            serde_json::from_str(&text).unwrap_or_else(|_| Value::String(text.into_owned()))
        };
        fields.insert(name, value);
    }
    Ok(Value::Object(fields))
}

/// Pinned normalizeQueryParams (server-adapter-BiJgaEVB.js:809): bracket keys
/// `parent[child]` group into a JSON-stringified object under the parent when no
/// plain key exists; plain keys keep every value so repeated keys stay arrays.
/// hono decodes with decodeURIComponent only, so `+` stays literal here where
/// form_urlencoded would render a space — the same divergence the existing
/// is_delta_query path already carries.
fn query_projection(query: Option<&str>) -> Vec<(String, Vec<String>)> {
    let Some(query) = query else {
        return Vec::new();
    };
    let mut plain: Vec<(String, Vec<String>)> = Vec::new();
    let mut brackets: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        let key = key.into_owned();
        let value = value.into_owned();
        match split_bracket_key(&key) {
            Some((parent, child)) => {
                if is_safe_object_key(&parent) && is_safe_object_key(&child) {
                    match brackets.iter_mut().find(|(group, _)| *group == parent) {
                        Some((_, children)) => {
                            // Pinned keeps the first string value per child
                            // (value.filter(string)[0]); repeated bracket keys
                            // never replace an existing child.
                            if !children.iter().any(|(name, _)| *name == child) {
                                children.push((child, value));
                            }
                        }
                        None => brackets.push((parent, vec![(child, value)])),
                    }
                }
            }
            None => {
                if is_safe_object_key(&key) {
                    match plain.iter_mut().find(|(name, _)| *name == key) {
                        Some((_, values)) => values.push(value),
                        None => plain.push((key, vec![value])),
                    }
                }
            }
        }
    }
    for (parent, children) in brackets {
        if plain.iter().any(|(name, _)| *name == parent) {
            continue;
        }
        // serde_json preserve_order keeps the pinned JSON.stringify insertion
        // order for the bracketed children.
        let object =
            children
                .into_iter()
                .fold(serde_json::Map::new(), |mut object, (name, value)| {
                    object.insert(name, Value::String(value));
                    object
                });
        plain.push((
            parent,
            vec![serde_json::to_string(&object).unwrap_or_default()],
        ));
    }
    plain
}

/// Mirrors pinned `^([^[]+)\[([^\]]+)\]$`: no bracket inside the parent, no `]`
/// inside the child, terminated by the final `]`.
fn split_bracket_key(key: &str) -> Option<(String, String)> {
    let open = key.find('[')?;
    if open == 0 || !key.ends_with(']') {
        return None;
    }
    let close = key.len() - 1;
    if close <= open + 1 {
        return None;
    }
    let child = &key[open + 1..close];
    if child.contains(']') {
        return None;
    }
    Some((key[..open].to_owned(), child.to_owned()))
}

const UNSAFE_OBJECT_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

fn is_safe_object_key(key: &str) -> bool {
    !UNSAFE_OBJECT_KEYS.contains(&key)
}

/// Pinned dispatch merge `{...queryParams, ...body}` (index.js:3989-4000) with
/// pickParams projection (route-builder-Dz18c3qm.js:4091): body wins per key and
/// only optional fields fall back to the query string. Query `filters` stays
/// inert because the pinned applyScoreFilters reads properties off the raw
/// string/array value and finds none; `scorerId` and `aggregation` are
/// zod-required and always present from the body.
fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    let projection = query_projection(query);
    if request.score_source.is_none() {
        request.score_source = projection
            .iter()
            .find(|(name, _)| name == "scoreSource")
            .map(|(_, values)| match values.len() {
                1 => ScoreSource::Text(values[0].clone()),
                _ => ScoreSource::Array(values.clone()),
            });
    }
    if request.compare_period.is_none() {
        // Empty strings are falsy in the pinned comparison gate; joined repeats
        // never match the enum and hit the shiftRange default arm, exactly like
        // the pinned switch on an array value.
        request.compare_period = projection
            .iter()
            .find(|(name, _)| name == "comparePeriod")
            .and_then(|(_, values)| {
                let raw = if values.len() == 1 {
                    values[0].clone()
                } else {
                    values.join(",")
                };
                (!raw.is_empty()).then_some(raw)
            });
    }
}

struct Validated {
    scorer_id: String,
    score_source: Option<ScoreSource>,
    aggregation: &'static str,
    filters: Option<Filters>,
    compare_period: Option<String>,
}

enum ScoreSource {
    Text(String),
    Array(Vec<String>),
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
        Some(Value::String(value)) => Some(ScoreSource::Text(value.clone())),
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
    let compare_period = root.get("comparePeriod").and_then(|value| {
        let period = value
            .as_str()
            .and_then(|name| static_member(&COMPARE_PERIODS, name));
        if period.is_none() {
            issues.push(("comparePeriod".to_owned(), COMPARE_PERIOD_ISSUE.to_owned()));
        }
        period.map(str::to_owned)
    });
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
    TextArray(Vec<String>),
    Timestamp(DateTime<Utc>),
    EpochMillis(i64),
    Json(Value),
}

fn aggregation_expression(aggregation: &str) -> &'static str {
    match aggregation {
        "avg" => "AVG((payload->>'score')::double precision)",
        "min" => "MIN((payload->>'score')::double precision)",
        "max" => "MAX((payload->>'score')::double precision)",
        "count" => "COUNT((payload->>'score')::double precision)::double precision",
        "last" => "(payload->>'score')::double precision",
        // The pinned default branch and count_distinct both resolve to SUM for
        // the scores table.
        _ => "SUM((payload->>'score')::double precision)",
    }
}

async fn aggregate(pool: &PgPool, request: &Validated) -> Result<(StatusCode, Value), String> {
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
                tracing::warn!(%finalize_error, "Score aggregate transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
) -> Result<(StatusCode, Value), String> {
    let previous_window = request
        .compare_period
        .as_deref()
        // Pinned gates the comparison on a truthy comparePeriod.
        .filter(|period| !period.is_empty())
        .and_then(|period| {
            let filters = request.filters.as_ref()?;
            let start_ms = filters.start_ms?;
            let end_ms = filters.end_ms?;
            Some(shift(start_ms, end_ms, period))
        });
    let comparing = previous_window.is_some();
    let mut binds = Vec::new();
    let current = scalar_select(request, None, &mut binds)?;
    let mut sql = format!("SELECT ({current}) AS value");
    if let Some(window) = previous_window {
        let previous = scalar_select(request, Some(window), &mut binds)?;
        sql.push_str(&format!(", ({previous}) AS previous_value"));
    }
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

fn shift(start_ms: i64, end_ms: i64, period: &str) -> (i64, i64) {
    let offset = match period {
        "previous_day" => 86_400_000_i64,
        "previous_week" => 604_800_000_i64,
        // previous_period shifts by the window duration itself.
        _ => end_ms - start_ms,
    };
    (start_ms - offset, end_ms - offset)
}

fn scalar_select(
    request: &Validated,
    window: Option<(i64, i64)>,
    binds: &mut Vec<Bind>,
) -> Result<String, String> {
    let filters = request.filters.as_ref();
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        MEASURE_GATE.to_owned(),
    ];
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    match &request.score_source {
        Some(ScoreSource::Text(value)) => {
            binds.push(Bind::Text(value.clone()));
            conditions.push(format!("payload->>'scoreSource' = ${}::text", binds.len()));
        }
        Some(ScoreSource::Array(values)) => {
            // Repeated query keys stay arrays: PostgreSQL has no text = text[]
            // operator, so this fails with 42883 exactly like the pinned
            // `"scoreSource" = $n` comparison on an array parameter.
            binds.push(Bind::TextArray(values.clone()));
            conditions.push(format!(
                "payload->>'scoreSource' = ${}::text[]",
                binds.len()
            ));
        }
        None => {}
    }
    let (start_ms, end_ms) = window.map_or_else(
        || filters.map_or((None, None), |filters| (filters.start_ms, filters.end_ms)),
        |(start, end)| (Some(start), Some(end)),
    );
    if let Some(start_ms) = start_ms {
        let operator = if filters.is_some_and(|filters| filters.start_exclusive) {
            ">"
        } else {
            ">="
        };
        conditions.push(time_bound(binds, operator, start_ms)?);
    }
    if let Some(end_ms) = end_ms {
        let operator = if filters.is_some_and(|filters| filters.end_exclusive) {
            "<"
        } else {
            "<="
        };
        conditions.push(time_bound(binds, operator, end_ms)?);
    }
    if let Some(filters) = filters {
        apply_filters(&mut conditions, binds, filters);
    }
    let expression = aggregation_expression(request.aggregation);
    let order = if request.aggregation == "last" {
        " ORDER BY timestamp DESC LIMIT 1"
    } else {
        ""
    };
    Ok(format!(
        "SELECT {expression} FROM {TABLE} WHERE {}{order}",
        conditions.join(" AND ")
    ))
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
        return Err("score aggregate comparison has a date outside the supported range".to_owned());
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
