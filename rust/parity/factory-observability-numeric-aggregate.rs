//! Native POST aggregate over local metric and feedback rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js getMetricAggregateArgsSchema /
//! getFeedbackAggregateArgsSchema with metricsFilterSchema /
//! feedbackFilterSchema + commonFilterFields, pg index.js:20455-20576
//! applyMetricFilters/pushMetricNameFilter/runMetricAggregateQuery/
//! getMetricAggregate, index.js:20135-20156 applyFeedbackFilters/
//! pushFeedbackIdentity/runFeedbackAggregateQuery/getFeedbackAggregate,
//! index.js:19960-20095 resolveDistinctColumnSql/metricAggregationSql/
//! aggregationSql/COST_SUMMARY_SELECT, index.js:20035-20070
//! shiftRange/changePercent, index.js:18794-18840 applyCommonFilters,
//! server-adapter-BiJgaEVB.js parseRouteBody:1628 + parseRouteQueryParams:1622
//! + runRoutePipeline:1844 params merge).
//!
//! Request pipeline mirrors the pinned adapter exactly: the body is zod-validated
//! alone (shape order; unknown keys stripped; missing body reports the pinned
//! root `undefined` issue), then merged params are {...query, ...body} with body
//! winning per key. These routes declare no queryParamSchema, so query values
//! reach the handler raw and unvalidated. Only optional scalar schema keys fall
//! back to raw query values, exactly as the landed score aggregate does:
//! `comparePeriod` (never enum-checked on the query path — unknown strings hit
//! the pinned shiftRange default duration arm; empty string is falsy and skips
//! comparison; repeated keys arrive as one array which is always truthy and
//! takes the duration arm), metric `distinctColumn` (raw; only consumed for
//! count_distinct, which body-only validation already forces to be present and
//! allowlisted), and feedback `feedbackSource` (raw; pinned identity pushes it
//! whenever defined, empty string included; repeated keys are joined into the
//! PostgreSQL array-literal text form the pinned parameter would produce).
//! Query `filters` never becomes structured scope: pinned applyMetricFilters /
//! applyFeedbackFilters read properties off the stringified value and find none.
//! Required body keys (metric `name`/`aggregation`, feedback `feedbackType`/
//! `aggregation`) are validated before the merge, so query values cannot rescue
//! a missing required field.
//!
//! Comparison fires when comparePeriod is truthy AND filters.timestamp carries
//! both bounds (pinned shiftRange truthy gate on start/end). Both windows run as
//! scalar columns of one statement, so they share a single snapshot.
//!
//! Aggregates mirror pinned aggregationSql/metricAggregationSql over the local
//! payload mapping: sum -> SUM(value::double precision), avg/min/max likewise,
//! count -> COUNT(value)::double precision, last -> the newest row via
//! ORDER BY timestamp DESC LIMIT 1, count_distinct -> COUNT(DISTINCT
//! distinctColumn)::double precision. Feedback has no count_distinct branch in
//! the pinned SQL and no distinctColumn field, so it falls through to the
//! default SUM arm on valueNumber. Metric rows carry the pinned cost summary
//! (SUM ... FILTER typeof number; CASE WHEN COUNT(DISTINCT costUnit)=1 THEN MIN
//! ELSE NULL). Metric non-count_distinct aggregates gate payload->'value' to
//! typeof number (pinned runMetricAggregateQuery WHERE clause); feedback always
//! gates payload->>'valueNumber' IS NOT NULL (pinned pushFeedbackIdentity).
//!
//! The aggregate runs on a freshly acquired connection marked close-on-drop
//! before BEGIN READ ONLY (94d5035dae landed pattern): when the request deadline
//! drops the begin future after PostgreSQL accepted BEGIN but before SQLx
//! observed ReadyForQuery, transaction depth stays 0 and the rollback guard
//! queues nothing; the mark guarantees the socket closes instead of rejoining
//! the pool with an open transaction. The statement timeout is set with
//! LEAST(current, 4000) so an operator's smaller configured timeout survives.
//! A confirmed rollback hands the socket back via return_to_pool, bypassing the
//! mark. Admission is capped at two concurrent queries per signal with a 5s
//! wall deadline.
//!
//! Disabled store returns the pinned 501 only after validation so malformed
//! bodies still surface the pinned 400 issues.

use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::factory_decision_query::date_millis;
use axum::http::StatusCode;
use mastra_contracts::v8_json_diagnostic::json_parse_error;

pub(super) const TABLE: &str = "scarlett_observability_events";
pub(super) const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
pub(super) const QUERY_DEADLINE: Duration = Duration::from_secs(5);
pub(super) const STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
const DATE_LIMIT_MS: i64 = 8_640_000_000_000_000;
pub(super) const BASELINE_CONDITION: &str =
    "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
pub(super) const MEASURE_GATE_VALUE: &str = "jsonb_typeof(payload->'value')='number'";
pub(super) const MEASURE_GATE_FEEDBACK: &str = "jsonb_typeof(payload->'value')='number'";
pub(super) const COST_SUM_EXPRESSION: &str =
    "SUM((payload->>'estimatedCost')::double precision) FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number')";
pub(super) const COST_UNIT_EXPRESSION: &str =
    "CASE WHEN COUNT(DISTINCT payload->>'costUnit') FILTER (WHERE payload->>'costUnit' IS NOT NULL)=1 THEN MIN(payload->>'costUnit') FILTER (WHERE payload->>'costUnit' IS NOT NULL) ELSE NULL END";

const AGGREGATIONS: [&str; 7] = ["sum", "avg", "min", "max", "count", "count_distinct", "last"];
const COMPARE_PERIODS: [&str; 3] = ["previous_period", "previous_day", "previous_week"];
const REVIEW_STATUSES: [&str; 2] = ["needs-review", "reviewed"];
/// Entity types accepted by the pinned nativeEnum, in schema order (landed
/// scores aggregate parity).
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
const DISTINCT_COLUMNS: [&str; 14] = [
    "entityType",
    "entityName",
    "parentEntityType",
    "parentEntityName",
    "rootEntityType",
    "rootEntityName",
    "name",
    "provider",
    "model",
    "environment",
    "executionSource",
    "serviceName",
    "threadId",
    "resourceId",
];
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
const FILTER_VALIDATION_KEYS: [(&str, bool); 22] = [
    ("traceId", false),
    ("spanId", false),
    ("entityType", true),
    ("entityName", false),
    ("entityVersionId", false),
    ("parentEntityType", true),
    ("parentEntityName", false),
    ("parentEntityVersionId", false),
    ("rootEntityType", true),
    ("rootEntityName", false),
    ("rootEntityVersionId", false),
    ("userId", false),
    ("organizationId", false),
    ("resourceId", false),
    ("runId", false),
    ("sessionId", false),
    ("threadId", false),
    ("requestId", false),
    ("experimentId", false),
    ("environment", false),
    ("serviceName", false),
    ("executionSource", false),
];

const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str = "count_distinct aggregation requires a 'distinctColumn' argument";
const UNION_ISSUE: &str = "Invalid input";
const DATE_ISSUE: &str = "Invalid input: expected date, received Date";

pub(super) const METRIC_ADMISSION: Semaphore = Semaphore::const_new(2);
pub(super) const FEEDBACK_ADMISSION: Semaphore = Semaphore::const_new(2);

pub(super) enum Bind {
    Text(String),
    TextArray(Vec<String>),
    Timestamp(DateTime<Utc>),
    EpochMillis(i64),
    Json(Value),
}

#[derive(Clone, Copy)]
pub(super) enum Signal {
    Metric,
    Feedback,
}

impl Signal {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Metric => "metric",
            Self::Feedback => "feedback",
        }
    }

    pub(super) fn busy(self) -> &'static str {
        match self {
            Self::Metric => "Metric aggregate is busy",
            Self::Feedback => "Feedback aggregate is busy",
        }
    }

    pub(super) fn db_error(self, error: sqlx::Error) -> String {
        format!("{} aggregate failed: {error}", self.kind())
    }

    pub(super) fn deadline(self) -> String {
        format!("{} aggregate deadline elapsed", self.kind())
    }
}

/// comparePeriod provenance: body values are enum-validated; query values reach
/// the pinned shiftRange raw (unknown strings take its default duration arm).
pub(super) enum PeriodSource {
    Body(&'static str),
    QueryStr(String),
    /// Repeated query keys are truthy arrays; the pinned duration arm never
    /// reads their contents.
    QueryArr,
}

impl PeriodSource {
    pub(super) fn truthy(&self) -> bool {
        match self {
            Self::Body(_) => true,
            Self::QueryStr(text) => !text.is_empty(),
            // JavaScript arrays are always truthy, even empty ones.
            Self::QueryArr => true,
        }
    }

    pub(super) fn named(&self) -> Option<&'static str> {
        match self {
            Self::Body(period) => Some(*period),
            Self::QueryStr(text) => static_member(&COMPARE_PERIODS, &text),
            Self::QueryArr => None,
        }
    }
}

pub(super) struct CommonFilters {
    pub(super) start_ms: Option<i64>,
    pub(super) end_ms: Option<i64>,
    pub(super) start_exclusive: bool,
    pub(super) end_exclusive: bool,
    pub(super) eq: Vec<(String, String)>,
    pub(super) tags: Vec<String>,
}

pub(super) struct MetricFilters {
    pub(super) common: CommonFilters,
    pub(super) trace_ids: Vec<String>,
    pub(super) experiment_ids: Vec<String>,
    pub(super) names: Vec<String>,
    pub(super) provider: Option<String>,
    pub(super) model: Option<String>,
    pub(super) cost_unit: Option<String>,
    pub(super) labels: Option<Value>,
}

pub(super) enum FeedbackTypeFilter {
    Single(String),
    Multiple(Vec<String>),
}

pub(super) struct FeedbackFilters {
    pub(super) common: CommonFilters,
    pub(super) feedback_type: Option<FeedbackTypeFilter>,
    pub(super) feedback_source: Option<String>,
    pub(super) feedback_user_id: Option<String>,
    pub(super) review_status: Option<String>,
}

pub(super) struct Request {
    pub(super) aggregation: &'static str,
    pub(super) distinct_column: Option<String>,
    pub(super) names: Vec<String>,
    pub(super) feedback_type: String,
    pub(super) feedback_source: Option<String>,
    pub(super) compare_period: Option<PeriodSource>,
    pub(super) metric_filters: Option<MetricFilters>,
    pub(super) feedback_filters: Option<FeedbackFilters>,
}

fn static_member(members: &[&'static str], name: &str) -> Option<&'static str> {
    members.iter().copied().find(|member| *member == name)
}

fn root_issue(received: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {received}")}],
        }),
    )
}

fn body_issue(message: String) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
    )
}

fn bad_request(issues: Vec<(String, String)>) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": issues.into_iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>(),
        }),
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

fn string_issue(field: &str, value: Option<&Value>) -> (String, String) {
    let received = value.map_or_else(|| "undefined", json_type_name);
    (field.to_owned(), format!("Invalid input: expected string, received {received}"))
}

fn string_issue_message(value: &Value) -> String {
    format!("Invalid input: expected string, received {}", json_type_name(value))
}

fn enum_issue(members: &[&'static str]) -> String {
    let list = members.iter().map(|member| format!("\"{member}\"")).collect::<Vec<_>>().join("|");
    format!("Invalid option: expected one of {list}")
}

fn enum_field(
    root: &serde_json::Map<String, Value>,
    key: &str,
    members: &[&'static str],
    issues: &mut Vec<(String, String)>,
    default: &'static str,
) -> &'static str {
    match root.get(key).and_then(Value::as_str) {
        Some(name) => match static_member(members, name) {
            Some(member) => member,
            None => {
                issues.push((key.to_owned(), enum_issue(members)));
                default
            }
        },
        None => {
            issues.push((key.to_owned(), enum_issue(members)));
            default
        }
    }
}

fn optional_enum(root: &serde_json::Map<String, Value>, key: &str, members: &[&'static str], issues: &mut Vec<(String, String)>) -> Option<&'static str> {
    root.get(key).and_then(|value| {
        let member = value.as_str().and_then(|name| static_member(members, name));
        if member.is_none() {
            issues.push((key.to_owned(), enum_issue(members)));
        }
        member
    })
}

fn string_field_path(root: &serde_json::Map<String, Value>, key: &str, field: &str, issues: &mut Vec<(String, String)>) -> Option<String> {
    match root.get(key) {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            issues.push(string_issue(field, Some(other)));
            None
        }
    }
}

fn string_array(value: &Value, field: &str, issues: &mut Vec<(String, String)>, max: Option<usize>) -> Vec<String> {
    let Value::Array(items) = value else {
        issues.push((field.to_owned(), format!("Invalid input: expected array, received {}", json_type_name(value))));
        return Vec::new();
    };
    if items.is_empty() {
        issues.push((field.to_owned(), "Too small: expected array to have >=1 items".to_owned()));
        return Vec::new();
    }
    if let Some(max) = max.filter(|max| items.len() > *max) {
        issues.push((field.to_owned(), format!("Too big: expected array to have <={max} items")));
        return Vec::new();
    }
    let mut values = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match item {
            Value::String(text) => values.push(text.clone()),
            other => issues.push((format!("{field}.{index}"), string_issue_message(other))),
        }
    }
    values
}

fn optional_string_array(root: &serde_json::Map<String, Value>, key: &str, issues: &mut Vec<(String, String)>, max: Option<usize>) -> Vec<String> {
    match root.get(key) {
        None => Vec::new(),
        Some(value) => string_array(value, &format!("filters.{key}"), issues, max),
    }
}

fn record_field(root: &serde_json::Map<String, Value>, key: &str, issues: &mut Vec<(String, String)>) -> Option<Value> {
    match root.get(key) {
        None => None,
        Some(Value::Object(map)) => {
            for (name, value) in map {
                if !value.is_string() {
                    issues.push((format!("filters.labels.{name}"), string_issue_message(value)));
                }
            }
            Some(Value::Object(map.clone()))
        }
        Some(other) => {
            issues.push((format!("filters.{key}"), format!("Invalid input: expected record, received {}", json_type_name(other))));
            None
        }
    }
}

fn boolean_field(range: &serde_json::Map<String, Value>, key: &str, field: &str, issues: &mut Vec<(String, String)>) -> bool {
    match range.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            issues.push((field.to_owned(), format!("Invalid input: expected boolean, received {}", json_type_name(other))));
            false
        }
        None => false,
    }
}

pub(super) fn validate_bytes(signal: Signal, body: &[u8], normalized_query: &Value) -> Result<Request, (StatusCode, Value)> {
    if body.iter().all(u8::is_ascii_whitespace) {
        // The pinned server leaves the body undefined; its zod fallback parses
        // `{}`, fails on the missing required field, and rethrows the undefined-root
        // issue unchanged.
        return Err(root_issue("undefined"));
    }
    let parsed: Value = serde_json::from_slice(body).map_err(|_| {
        let message = json_parse_error(&String::from_utf8_lossy(body))
            .unwrap_or_else(|| "Invalid JSON in request body".to_owned());
        body_issue(message)
    })?;
    validate(signal, parsed, normalized_query)
}

pub(super) fn validate(signal: Signal, parsed_body: Value, normalized_query: &Value) -> Result<Request, (StatusCode, Value)> {
    let root = match parsed_body {
        Value::Object(map) => map,
        other => return Err(root_issue(json_type_name(&other))),
    };
    let mut issues: Vec<(String, String)> = Vec::new();
    let mut request = match signal {
        Signal::Metric => validate_metric(&root, &mut issues),
        Signal::Feedback => validate_feedback(&root, &mut issues),
    };
    if !issues.is_empty() {
        return Err(bad_request(issues));
    }
    apply_query_fallbacks(&mut request, normalized_query);
    // Pinned resolveDistinctColumnSql runs after the merged query/body args: the
    // refine fires only when the merged distinctColumn is still absent.
    if request.aggregation == "count_distinct" && request.distinct_column.is_none() {
        issues.push(("distinctColumn".to_owned(), DISTINCT_COLUMN_REFINE_ISSUE.to_owned()));
        return Err(bad_request(issues));
    }
    Ok(request)
}

fn apply_query_fallbacks(request: &mut Request, query: &Value) {
    let Value::Object(query_map) = query else { return };
    if request.compare_period.is_none() {
        request.compare_period = match query_map.get("comparePeriod") {
            Some(Value::String(text)) => Some(PeriodSource::QueryStr(text.clone())),
            Some(Value::Array(_)) => Some(PeriodSource::QueryArr),
            _ => None,
        };
    }
    if request.distinct_column.is_none() {
        request.distinct_column = query_map.get("distinctColumn").and_then(Value::as_str).map(str::to_owned);
    }
    if request.feedback_source.is_none() {
        request.feedback_source = match query_map.get("feedbackSource") {
            Some(Value::String(text)) => Some(text.clone()),
            Some(Value::Array(items)) => {
                let quoted: Vec<String> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|text| format!("\"{text}\""))
                    .collect();
                if quoted.is_empty() {
                    None
                } else {
                    // Pinned pushes the array parameter against a text column;
                    // node-postgres serializes it as a quoted PostgreSQL array
                    // literal, which PostgreSQL casts back to text[].
                    Some(format!("{{{}}}", quoted.join(",")))
                }
            }
            _ => None,
        };
    }
}

fn validate_metric(root: &serde_json::Map<String, Value>, issues: &mut Vec<(String, String)>) -> Request {
    let names = match root.get("name") {
        None => {
            issues.push(("name".to_owned(), "Invalid input: expected array, received undefined".to_owned()));
            Vec::new()
        }
        Some(value) => string_array(value, "name", issues, None),
    };
    let aggregation = enum_field(root, "aggregation", &AGGREGATIONS, issues, "sum");
    let distinct_column = root.get("distinctColumn").and_then(|value| {
        match value.as_str().and_then(|name| static_member(&DISTINCT_COLUMNS, name)) {
            Some(column) => Some(column.to_owned()),
            None => {
                issues.push(("distinctColumn".to_owned(), enum_issue(&DISTINCT_COLUMNS)));
                None
            }
        }
    });
    let metric_filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => Some(validate_metric_filters(filters_root, issues)),
        Some(other) => {
            issues.push(("filters".to_owned(), format!("Invalid input: expected object, received {}", json_type_name(other))));
            None
        }
    };
    let compare_period = optional_enum(root, "comparePeriod", &COMPARE_PERIODS, issues);
    Request {
        aggregation,
        distinct_column,
        names,
        feedback_type: String::new(),
        feedback_source: None,
        compare_period: compare_period.map(PeriodSource::Body),
        metric_filters,
        feedback_filters: None,
    }
}

fn validate_feedback(root: &serde_json::Map<String, Value>, issues: &mut Vec<(String, String)>) -> Request {
    let feedback_type = match root.get("feedbackType") {
        Some(Value::String(text)) => text.clone(),
        other => {
            issues.push(string_issue("feedbackType", other));
            String::new()
        }
    };
    let feedback_source = string_field_path(root, "feedbackSource", "feedbackSource", issues);
    let aggregation = enum_field(root, "aggregation", &AGGREGATIONS, issues, "sum");
    let feedback_filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => Some(validate_feedback_filters(filters_root, issues)),
        Some(other) => {
            issues.push(("filters".to_owned(), format!("Invalid input: expected object, received {}", json_type_name(other))));
            None
        }
    };
    let compare_period = optional_enum(root, "comparePeriod", &COMPARE_PERIODS, issues);
    Request {
        aggregation,
        distinct_column: None,
        names: Vec::new(),
        feedback_type,
        feedback_source,
        compare_period: compare_period.map(PeriodSource::Body),
        metric_filters: None,
        feedback_filters,
    }
}

fn validate_metric_filters(filters_root: &serde_json::Map<String, Value>, issues: &mut Vec<(String, String)>) -> MetricFilters {
    let parts = validate_common(filters_root, issues);
    let source_raw = string_field_path(filters_root, "source", "filters.source", issues);
    let trace_ids = optional_string_array(filters_root, "traceIds", issues, Some(1000));
    let experiment_ids = optional_string_array(filters_root, "experimentIds", issues, Some(1000));
    let names = optional_string_array(filters_root, "name", issues, None);
    let provider = string_field_path(filters_root, "provider", "filters.provider", issues);
    let model = string_field_path(filters_root, "model", "filters.model", issues);
    let cost_unit = string_field_path(filters_root, "costUnit", "filters.costUnit", issues);
    let labels = record_field(filters_root, "labels", issues);
    let common = build_common(&parts, source_raw.as_deref());
    MetricFilters { common, trace_ids, experiment_ids, names, provider, model, cost_unit, labels }
}

fn validate_feedback_filters(filters_root: &serde_json::Map<String, Value>, issues: &mut Vec<(String, String)>) -> FeedbackFilters {
    let parts = validate_common(filters_root, issues);
    let source_raw = string_field_path(filters_root, "source", "filters.source", issues);
    let feedback_type = match filters_root.get("feedbackType") {
        None => None,
        Some(Value::String(text)) => Some(FeedbackTypeFilter::Single(text.clone())),
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            let mut failed = false;
            for item in items {
                match item {
                    Value::String(id) => ids.push(id.clone()),
                    _ => {
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                issues.push(("filters.feedbackType".to_owned(), UNION_ISSUE.to_owned()));
                None
            } else {
                Some(FeedbackTypeFilter::Multiple(ids))
            }
        }
        Some(_) => {
            issues.push(("filters.feedbackType".to_owned(), UNION_ISSUE.to_owned()));
            None
        }
    };
    let feedback_source = string_field_path(filters_root, "feedbackSource", "filters.feedbackSource", issues);
    let feedback_user_id = string_field_path(filters_root, "feedbackUserId", "filters.feedbackUserId", issues);
    let review_status = match filters_root.get("reviewStatus") {
        Some(value) if !value.as_str().unwrap_or("").is_empty() => match value.as_str().and_then(|name| static_member(&REVIEW_STATUSES, name)) {
            Some(status) => Some(status.to_owned()),
            None => {
                issues.push(("filters.reviewStatus".to_owned(), enum_issue(&REVIEW_STATUSES)));
                None
            }
        },
        _ => None,
    };
    let common = build_common(&parts, source_raw.as_deref());
    FeedbackFilters { common, feedback_type, feedback_source, feedback_user_id, review_status }
}

struct CommonParts {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    start_exclusive: bool,
    end_exclusive: bool,
    validated: Vec<(&'static str, String)>,
    execution_source: Option<String>,
    tags: Vec<String>,
}

fn validate_common(filters_root: &serde_json::Map<String, Value>, issues: &mut Vec<(String, String)>) -> CommonParts {
    let mut parts = CommonParts {
        start_ms: None,
        end_ms: None,
        start_exclusive: false,
        end_exclusive: false,
        validated: Vec::new(),
        execution_source: None,
        tags: Vec::new(),
    };
    match filters_root.get("timestamp") {
        None => {}
        Some(Value::Object(range)) => {
            parts.start_ms = coerce_epoch_ms(range.get("start"), "filters.timestamp.start", issues);
            parts.end_ms = coerce_epoch_ms(range.get("end"), "filters.timestamp.end", issues);
            parts.start_exclusive = boolean_field(range, "startExclusive", "filters.timestamp.startExclusive", issues);
            parts.end_exclusive = boolean_field(range, "endExclusive", "filters.timestamp.endExclusive", issues);
        }
        Some(other) => issues.push(("filters.timestamp".to_owned(), format!("Invalid input: expected object, received {}", json_type_name(other)))),
    }
    let mut execution_source: Option<String> = None;
    for (key, is_enum) in FILTER_VALIDATION_KEYS {
        let Some(value) = filters_root.get(key) else { continue };
        if is_enum {
            match value.as_str() {
                Some(name) if ENTITY_TYPES.contains(&name) => parts.validated.push((key, name.to_owned())),
                _ => issues.push((format!("filters.{key}"), ENTITY_TYPE_ISSUE.to_owned())),
            }
            continue;
        }
        match value {
            Value::String(text) => {
                if key == "executionSource" {
                    execution_source = Some(text.clone());
                }
                parts.validated.push((key, text.clone()));
            }
            other => issues.push((format!("filters.{key}"), string_issue_message(other))),
        }
    }
    parts.execution_source = execution_source;
    match filters_root.get("tags") {
        None => {}
        Some(Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(tag) => parts.tags.push(tag.clone()),
                    other => issues.push((format!("filters.tags.{index}"), string_issue_message(other))),
                }
            }
        }
        Some(other) => issues.push(("filters.tags".to_owned(), format!("Invalid input: expected array, received {}", json_type_name(other)))),
    }
    parts
}

fn build_common(parts: &CommonParts, source_raw: Option<&str>) -> CommonFilters {
    let mut eq = Vec::new();
    for key in PUSH_EQ_KEYS {
        if let Some((_, value)) = parts.validated.iter().find(|(name, _)| *name == key) {
            eq.push((key.to_owned(), value.clone()));
        }
    }
    if let Some(resolved) = parts.execution_source.as_deref().or(source_raw) {
        eq.push(("executionSource".to_owned(), resolved.to_owned()));
    }
    CommonFilters {
        start_ms: parts.start_ms,
        end_ms: parts.end_ms,
        start_exclusive: parts.start_exclusive,
        end_exclusive: parts.end_exclusive,
        eq,
        tags: parts.tags.clone(),
    }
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
    date_millis(text)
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
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
    }
}

pub(super) fn time_bound(binds: &mut Vec<Bind>, operator: &str, epoch_ms: i64) -> Result<String, String> {
    if epoch_ms.unsigned_abs() > DATE_LIMIT_MS as u64 {
        return Err("aggregate comparison has a date outside the supported range".to_owned());
    }
    if let Some(moment) = DateTime::from_timestamp_millis(epoch_ms).filter(|time| time.year() > -4712) {
        binds.push(Bind::Timestamp(moment));
        Ok(format!("timestamp {operator} ${}::timestamptz", binds.len()))
    } else {
        binds.push(Bind::EpochMillis(epoch_ms));
        Ok(format!("extract(epoch FROM timestamp) * 1000 {operator} ${}::bigint", binds.len()))
    }
}

/// Matches JS `JSON.stringify(Number(x))`: integral doubles serialize without a
/// trailing `.0`, non-integral doubles keep their shortest round-trip form.
pub(super) fn finite_or_null(value: Option<f64>) -> Value {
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

pub(super) fn change_percent(current: Option<f64>, previous: Option<f64>) -> Value {
    match (current, previous) {
        (Some(current), Some(previous)) if previous != 0.0 => {
            finite_or_null(Some((current - previous) / previous.abs() * 100.0))
        }
        _ => Value::Null,
    }
}

pub(super) fn shift(start_ms: i64, end_ms: i64, period: Option<&str>) -> (i64, i64) {
    let offset = match period {
        Some("previous_day") => 86_400_000,
        Some("previous_week") => 604_800_000,
        _ => end_ms - start_ms,
    };
    (start_ms - offset, end_ms - offset)
}
