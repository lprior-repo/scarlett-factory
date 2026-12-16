//! Native POST aggregate over local metric and feedback rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js getMetricAggregateArgsSchema /
//! getFeedbackAggregateArgsSchema with metricsFilterSchema /
//! feedbackFilterSchema + commonFilterFields, pg index.js:20455-20576
//! applyMetricFilters/pushMetricNameFilter/runMetricAggregateQuery/
//! getMetricAggregate, index.js:20135-20156 applyFeedbackFilters/
//! pushFeedbackIdentity/runFeedbackAggregateQuery/getFeedbackAggregate,
//! index.js:19966-20095 metricAggregationSql/aggregationSql/COST_SUMMARY_SELECT,
//! index.js:20035-20070 shiftRange/changePercent, server adapter
//! server-adapter-BiJgaEVB.js parseRouteBody:1628 + runRoutePipeline:1844).
//!
//! Query semantics: merged params are {...query, ...body} with body winning;
//! zod validates the merged object in schema shape order; unknown keys are
//! stripped. Metric comparison fires when comparePeriod is set AND filters
//! has a truthy timestamp AND the shifted range is non-null (both bounds
//! present); feedback comparison uses the same gate. Both windows run in one
//! transaction snapshot so the previous value is computed against the same
//! data as the current one.
//!
//! Aggregates: sum -> SUM(value::double precision), avg -> AVG, min -> MIN,
//! max -> MAX, count -> COUNT(value)::double precision, last -> (array_agg
//! (value ORDER BY timestamp DESC))[1] via per-window ORDER BY timestamp DESC
//! LIMIT 1 subqueries, count_distinct -> COUNT(DISTINCT distinctColumn).
//! Metric count_distinct requires distinctColumn (pinned refine:
//! "distinctColumn is required when aggregation is 'count_distinct'" at path
//! distinctColumn); the allowlist is the pinned METRIC_DISTINCT_COLUMNS set.
//! Feedback has no count_distinct branch in the pinned SQL and no distinctColumn
//! field, so count_distinct on feedback falls through to the default SUM arm.
//! Metric rows also carry SUM/CASE cost summary fields with pinned null rules.
//!
//! WHERE shape per pinned pushEq/pushIn/applyCommonFilters: kind = signal
//! plus the local org/user baseline condition ANDed everywhere; metric adds
//! value-number gate for non-count_distinct aggregates (pinned runMetricAggregateQuery
//! filters WHERE jsonb_typeof(payload->'value')='number' before aggregation, so
//! sum/avg/min/max/count/last ignore non-numeric values while count_distinct
//! runs unfiltered on the distinct column), top-level name IN, common filters
//! (timestamp >=/<= or </> with exclusive flags, 22 pushEq fields in pinned
//! order with executionSource ?? source fallback, tags @> when nonempty),
//! traceIds IN, experimentIds IN, filters.name IN, provider/model/costUnit eq,
//! labels @> jsonb when truthy. Feedback adds top-level feedbackType eq,
//! top-level feedbackSource eq when defined, value-number gate
//! (payload->>'valueNumber' IS NOT NULL), common filters, filters.feedbackType
//! single/array filter, feedbackSource ?? source eq when nonempty,
//! feedbackUserId eq when nonempty, reviewStatus eq when present.
//!
//! Values: numeric payloads cast through ::double precision (Postgres NULL /
//! cast failure -> SQL NULL -> JSON null); finite_or_null renders NaN/inf as
//! null matching pinned Number/finite rules; change percent null when either
//! window missing or previous is zero.
//!
//! Disabled store returns the pinned 501 only after validation so malformed
//! bodies still surface the pinned 400 issues. Admission is capped at two
//! concurrent queries per signal with 5s wall and 4s statement deadlines on a
//! read-only isolated connection rolled back before return.

use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tokio::sync::Semaphore;

use super::factory_decision_query::date_millis;

const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const QUERY_DEADLINE: Duration = Duration::from_secs(5);
const STATEMENT_TIMEOUT_SQL: &str = "SET LOCAL statement_timeout='4s'";
const DATE_LIMIT_MS: i64 = 8_640_000_000_000_000;
const BASELINE_CONDITION: &str =
    "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const MEASURE_GATE_VALUE: &str = "jsonb_typeof(payload->'value')='number'";
const MEASURE_GATE_FEEDBACK: &str = "(payload->>'valueNumber') IS NOT NULL";
const COST_SUM_EXPRESSION: &str =
    "SUM((payload->>'estimatedCost')::double precision) FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number')";
const COST_UNIT_EXPRESSION: &str = "CASE WHEN COUNT(DISTINCT payload->>'costUnit') FILTER (WHERE payload->>'costUnit' IS NOT NULL)=1 THEN MIN(payload->>'costUnit') FILTER (WHERE payload->>'costUnit' IS NOT NULL) ELSE NULL END";

const AGGREGATIONS: [&str; 7] = ["sum", "avg", "min", "max", "count", "count_distinct", "last"];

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

const ENTITY_TYPES: [&str; 4] = ["TRACE", "SPAN", "TOOL_CALL", "GEN_AI"];
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"TRACE\"|\"SPAN\"|\"TOOL_CALL\"|\"GEN_AI\"";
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
const DISTINCT_COLUMN_ISSUE: &str = "Invalid option: expected one of \"entityType\"|\"entityName\"|\"parentEntityType\"|\"parentEntityName\"|\"rootEntityType\"|\"rootEntityName\"|\"name\"|\"provider\"|\"model\"|\"environment\"|\"executionSource\"|\"serviceName\"|\"threadId\"|\"resourceId\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str = "distinctColumn is required when aggregation is 'count_distinct'";
const COMPARE_PERIODS: [&str; 3] = ["previous_period", "previous_day", "previous_week"];
const REVIEW_STATUSES: [&str; 2] = ["needs-review", "reviewed"];
const UNION_ISSUE: &str = "Invalid input: expected string, received array";

const METRIC_ADMISSION: Semaphore = Semaphore::const_new(2);
const FEEDBACK_ADMISSION: Semaphore = Semaphore::const_new(2);

enum Bind {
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
    fn kind(self) -> &'static str {
        match self {
            Self::Metric => "metric",
            Self::Feedback => "feedback",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Metric => "metric",
            Self::Feedback => "feedback",
        }
    }

    fn busy(self) -> &'static str {
        match self {
            Self::Metric => "Metric aggregate is busy",
            Self::Feedback => "Feedback aggregate is busy",
        }
    }

    fn db_error(self, error: sqlx::Error) -> String {
        format!("{} aggregate failed: {error}", self.label())
    }

    fn deadline(self) -> String {
        format!("{} aggregate deadline elapsed", self.label())
    }
}

struct CommonFilters {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    start_exclusive: bool,
    end_exclusive: bool,
    eq: Vec<(String, String)>,
    tags: Vec<String>,
}

struct MetricFilters {
    common: CommonFilters,
    trace_ids: Vec<String>,
    experiment_ids: Vec<String>,
    names: Vec<String>,
    provider: Option<String>,
    model: Option<String>,
    cost_unit: Option<String>,
    labels: Option<Value>,
}

enum FeedbackTypeFilter {
    Single(String),
    Multiple(Vec<String>),
}

struct FeedbackFilters {
    common: CommonFilters,
    feedback_type: Option<FeedbackTypeFilter>,
    feedback_source: Option<String>,
    feedback_user_id: Option<String>,
    review_status: Option<String>,
}

struct Request {
    aggregation: &'static str,
    distinct_column: Option<&'static str>,
    names: Vec<String>,
    feedback_type: String,
    feedback_source: Option<String>,
    compare_period: Option<&'static str>,
    metric_filters: Option<MetricFilters>,
    feedback_filters: Option<FeedbackFilters>,
}

fn root_issue(received: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{"field": "", "message": format!("Invalid input: expected object, received {received}")}],
        }),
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
    (
        field.to_owned(),
        format!("Invalid input: expected string, received {received}"),
    )
}

fn string_issue_message(value: &Value) -> String {
    format!("Invalid input: expected string, received {}", json_type_name(value))
}

fn enum_issue(members: &[&'static str]) -> String {
    let list = members
        .iter()
        .map(|member| format!("\"{member}\""))
        .collect::<Vec<_>>()
        .join("|");
    format!("Invalid option: expected one of {list}")
}

fn static_member(members: &[&'static str], name: &str) -> Option<&'static str> {
    members.iter().copied().find(|member| *member == name)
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

fn optional_enum(
    root: &serde_json::Map<String, Value>,
    key: &str,
    members: &[&'static str],
    issues: &mut Vec<(String, String)>,
) -> Option<&'static str> {
    root.get(key).and_then(|value| {
        let member = value.as_str().and_then(|name| static_member(members, name));
        if member.is_none() {
            issues.push((key.to_owned(), enum_issue(members)));
        }
        member
    })
}

fn string_field_path(
    root: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<String> {
    match root.get(key) {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            issues.push(string_issue(field, Some(other)));
            None
        }
    }
}

fn string_array(
    value: &Value,
    field: &str,
    issues: &mut Vec<(String, String)>,
    max: Option<usize>,
) -> Vec<String> {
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

fn optional_string_array(
    root: &serde_json::Map<String, Value>,
    key: &str,
    issues: &mut Vec<(String, String)>,
    max: Option<usize>,
) -> Vec<String> {
    match root.get(key) {
        None => Vec::new(),
        Some(value) => string_array(value, &format!("filters.{key}"), issues, max),
    }
}

fn record_field(
    root: &serde_json::Map<String, Value>,
    key: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<Value> {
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

fn boolean_field(
    range: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> bool {
    match range.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            issues.push((
                field.to_owned(),
                format!("Invalid input: expected boolean, received {}", json_type_name(other)),
            ));
            false
        }
        None => false,
    }
}

fn validate(
    signal: Signal,
    parsed_body: Option<Value>,
    normalized_query: &Value,
) -> Result<Request, (StatusCode, Value)> {
    let mut root = match parsed_body {
        None => return Err(root_issue("undefined")),
        Some(Value::Object(map)) => map,
        Some(other) => return Err(root_issue(json_type_name(&other))),
    };
    if let Value::Object(query_map) = normalized_query {
        for (key, value) in query_map {
            root.entry(key.clone()).or_insert(value.clone());
        }
    }
    let mut issues: Vec<(String, String)> = Vec::new();
    let request = match signal {
        Signal::Metric => validate_metric(&root, &mut issues),
        Signal::Feedback => validate_feedback(&root, &mut issues),
    };
    if !issues.is_empty() {
        return Err(bad_request(issues));
    }
    if matches!(signal, Signal::Metric)
        && request.aggregation == "count_distinct"
        && root.get("distinctColumn").is_none()
    {
        return Err(bad_request(vec![(
            "distinctColumn".to_owned(),
            DISTINCT_COLUMN_REFINE_ISSUE.to_owned(),
        )]));
    }
    Ok(request)
}

fn validate_metric(root: &serde_json::Map<String, Value>, issues: &mut Vec<(String, String)>) -> Request {
    let names = match root.get("name") {
        None => {
            issues.push((
                "name".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
        }
        Some(value) => string_array(value, "name", issues, None),
    };
    let aggregation = enum_field(root, "aggregation", &AGGREGATIONS, issues, "sum");
    let distinct_column = root.get("distinctColumn").and_then(|value| {
        match value.as_str().and_then(|name| static_member(&DISTINCT_COLUMNS, name)) {
            Some(column) => Some(column),
            None => {
                issues.push(("distinctColumn".to_owned(), DISTINCT_COLUMN_ISSUE.to_owned()));
                None
            }
        }
    });
    let metric_filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => Some(validate_metric_filters(filters_root, issues)),
        Some(other) => {
            issues.push((
                "filters".to_owned(),
                format!("Invalid input: expected object, received {}", json_type_name(other)),
            ));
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
        compare_period,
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
            issues.push((
                "filters".to_owned(),
                format!("Invalid input: expected object, received {}", json_type_name(other)),
            ));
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
        compare_period,
        metric_filters: None,
        feedback_filters,
    }
}

fn validate_metric_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> MetricFilters {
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
    MetricFilters {
        common,
        trace_ids,
        experiment_ids,
        names,
        provider,
        model,
        cost_unit,
        labels,
    }
}

fn validate_feedback_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> FeedbackFilters {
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
        None => None,
        Some(value) => match value.as_str().and_then(|name| static_member(&REVIEW_STATUSES, name)) {
            Some(status) => Some(status.to_owned()),
            None => {
                issues.push(("filters.reviewStatus".to_owned(), enum_issue(&REVIEW_STATUSES)));
                None
            }
        },
    };
    let common = build_common(&parts, source_raw.as_deref());
    FeedbackFilters {
        common,
        feedback_type,
        feedback_source,
        feedback_user_id,
        review_status,
    }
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
        Some(other) => issues.push((
            "filters.timestamp".to_owned(),
            format!("Invalid input: expected object, received {}", json_type_name(other)),
        )),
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
        Some(other) => issues.push((
            "filters.tags".to_owned(),
            format!("Invalid input: expected array, received {}", json_type_name(other)),
        )),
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

fn coerce_epoch_ms(value: Option<&Value>, field: &str, issues: &mut Vec<(String, String)>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => Some(0),
        Some(Value::Number(number)) => {
            let magnitude = number.as_f64().map_or(f64::MAX, |value| value.abs());
            if magnitude <= 8.64e15 {
                number.as_i64()
            } else {
                issues.push((field.to_owned(), DATE_ISSUE.to_owned()));
                None
            }
        }
        Some(Value::Bool(flag)) => Some(if *flag { 1 } else { 0 }),
        Some(Value::String(text)) => parse_epoch_ms(text),
        Some(Value::Array(items)) => {
            let joined = date_array_to_string(items);
            parse_epoch_ms(&joined)
        }
        Some(Value::Object(_)) => {
            issues.push((field.to_owned(), DATE_ISSUE.to_owned()));
            None
        }
    }
}

const DATE_ISSUE: &str = "Invalid input: expected date, received Date";

fn parse_epoch_ms(text: &str) -> Option<i64> {
    let parsed = date_millis(text);
    if parsed.filter(|value| value.abs() <= DATE_LIMIT_MS).is_some() {
        return parsed;
    }
    for fmt in [
        "%B %d, %Y",
        "%b %d, %Y",
        "%B %Y",
        "%b %Y",
        "%Y-%m-%dT%H:%M:%S%.fZ",
        "%Y-%m-%dT%H:%M:%SZ",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(date) = NaiveDate::parse_from_str(text, fmt) {
            let utc = date.and_hms_opt(0, 0, 0)?.and_utc();
            let millis = utc.timestamp_millis();
            if millis.abs() <= DATE_LIMIT_MS {
                return Some(millis);
            }
        }
    }
    None
}

fn date_array_to_string(items: &[Value]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|item| match item {
            Value::String(text) => text.clone(),
            other => json_type_name(other).to_owned(),
        })
        .collect();
    parts.join(",")
}

fn time_bound(binds: &mut Vec<Bind>, operator: &str, epoch_ms: i64) -> Result<String, String> {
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

fn finite_or_null(value: Option<f64>) -> Value {
    match value {
        Some(number) if number.is_finite() => json!(number),
        _ => Value::Null,
    }
}

fn change_percent(current: Option<f64>, previous: Option<f64>) -> Value {
    match (current, previous) {
        (Some(cur), Some(prev)) if prev != 0.0 => json!((cur - prev) / prev.abs() * 100.0),
        _ => Value::Null,
    }
}

fn shift(start_ms: i64, end_ms: i64, period: &str) -> (i64, i64) {
    let offset = match period {
        "previous_day" => 86_400_000,
        "previous_week" => 604_800_000,
        _ => end_ms - start_ms,
    };
    (start_ms - offset, end_ms - offset)
}

fn push_eq(binds: &mut Vec<Bind>, conditions: &mut Vec<String>, key: &str, value: &str) {
    binds.push(Bind::Text(value.to_owned()));
    conditions.push(format!("payload->>'{key}' = ${}::text", binds.len()));
}

fn push_in_column(binds: &mut Vec<Bind>, conditions: &mut Vec<String>, column: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    binds.push(Bind::TextArray(values.to_vec()));
    conditions.push(format!("payload->>'{column}' = ANY(${}::text[])", binds.len()));
}

fn push_common(
    binds: &mut Vec<Bind>,
    conditions: &mut Vec<String>,
    common: &CommonFilters,
    window: Option<(i64, i64)>,
) -> Result<(), String> {
    let (start_ms, end_ms) = match window {
        Some((start_ms, end_ms)) => (Some(start_ms), Some(end_ms)),
        None => (common.start_ms, common.end_ms),
    };
    if let Some(start_ms) = start_ms {
        let operator = if common.start_exclusive { ">" } else { ">=" };
        conditions.push(time_bound(binds, operator, start_ms)?);
    }
    if let Some(end_ms) = end_ms {
        let operator = if common.end_exclusive { "<" } else { "<=" };
        conditions.push(time_bound(binds, operator, end_ms)?);
    }
    for (key, value) in &common.eq {
        push_eq(binds, conditions, key, value);
    }
    if !common.tags.is_empty() {
        binds.push(Bind::Json(json!(common.tags)));
        conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
    }
    Ok(())
}

fn conditions_for(
    signal: Signal,
    request: &Request,
    window: Option<(i64, i64)>,
    binds: &mut Vec<Bind>,
) -> Result<Vec<String>, String> {
    let mut conditions = vec![
        format!("kind='{}'", signal.kind()),
        BASELINE_CONDITION.to_owned(),
    ];
    match signal {
        Signal::Metric => {
            if request.aggregation != "count_distinct" {
                conditions.push(MEASURE_GATE_VALUE.to_owned());
            }
            push_in_column(binds, &mut conditions, "name", &request.names);
            if let Some(filters) = &request.metric_filters {
                push_common(binds, &mut conditions, &filters.common, window)?;
                push_in_column(binds, &mut conditions, "traceId", &filters.trace_ids);
                push_in_column(binds, &mut conditions, "experimentId", &filters.experiment_ids);
                push_in_column(binds, &mut conditions, "name", &filters.names);
                if let Some(value) = &filters.provider {
                    push_eq(binds, &mut conditions, "provider", value);
                }
                if let Some(value) = &filters.model {
                    push_eq(binds, &mut conditions, "model", value);
                }
                if let Some(value) = &filters.cost_unit {
                    push_eq(binds, &mut conditions, "costUnit", value);
                }
                if let Some(labels) = &filters.labels {
                    binds.push(Bind::Json(labels.clone()));
                    conditions.push(format!("payload->'labels' @> ${}::jsonb", binds.len()));
                }
            }
        }
        Signal::Feedback => {
            push_eq(binds, &mut conditions, "feedbackType", &request.feedback_type);
            if let Some(source) = &request.feedback_source {
                push_eq(binds, &mut conditions, "feedbackSource", source);
            }
            conditions.push(MEASURE_GATE_FEEDBACK.to_owned());
            if let Some(filters) = &request.feedback_filters {
                push_common(binds, &mut conditions, &filters.common, window)?;
                match &filters.feedback_type {
                    Some(FeedbackTypeFilter::Single(value)) => push_eq(binds, &mut conditions, "feedbackType", value),
                    Some(FeedbackTypeFilter::Multiple(ids)) if !ids.is_empty() => {
                        binds.push(Bind::TextArray(ids.clone()));
                        conditions.push(format!("payload->>'feedbackType' = ANY(${}::text[])", binds.len()));
                    }
                    _ => {}
                }
                if let Some(source) = filters.feedback_source.as_deref().filter(|value| !value.is_empty()) {
                    push_eq(binds, &mut conditions, "feedbackSource", source);
                }
                if let Some(user_id) = filters.feedback_user_id.as_deref().filter(|value| !value.is_empty()) {
                    push_eq(binds, &mut conditions, "feedbackUserId", user_id);
                }
                if let Some(status) = &filters.review_status {
                    push_eq(binds, &mut conditions, "reviewStatus", status);
                }
            }
        }
    }
    Ok(conditions)
}

fn value_expression(signal: Signal, request: &Request) -> String {
    let column = match signal {
        Signal::Metric => "value",
        Signal::Feedback => "valueNumber",
    };
    match request.aggregation {
        "avg" => format!("AVG((payload->>'{column}')::double precision)"),
        "min" => format!("MIN((payload->>'{column}')::double precision)"),
        "max" => format!("MAX((payload->>'{column}')::double precision)"),
        "count" => format!("COUNT((payload->>'{column}')::double precision)::double precision"),
        "last" => format!("(payload->>'{column}')::double precision"),
        "count_distinct" if matches!(signal, Signal::Metric) => {
            let column = request.distinct_column.unwrap_or("name");
            format!("COUNT(DISTINCT payload->>'{column}')::double precision")
        }
        _ => format!("SUM((payload->>'{column}')::double precision)"),
    }
}

fn window_select(
    signal: Signal,
    request: &Request,
    window: Option<(i64, i64)>,
    binds: &mut Vec<Bind>,
) -> Result<String, String> {
    let conditions = conditions_for(signal, request, window, binds)?;
    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };
    let mut fields = vec![format!("'value', {}", value_expression(signal, request))];
    if matches!(signal, Signal::Metric) {
        fields.push(format!("'estimated_cost', {COST_SUM_EXPRESSION}"));
        fields.push(format!("'cost_unit', {COST_UNIT_EXPRESSION}"));
    }
    let order = if request.aggregation == "last" {
        " ORDER BY timestamp DESC LIMIT 1"
    } else {
        ""
    };
    Ok(format!(
        "(SELECT jsonb_build_object({}) FROM {TABLE} {where_clause}{order})",
        fields.join(", ")
    ))
}

pub(super) async fn handle(
    pool: &PgPool,
    signal: Signal,
    parsed_body: Option<Value>,
    normalized_query: &Value,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let request = match validate(signal, parsed_body, normalized_query) {
        Ok(request) => request,
        Err(response) => return Ok(response),
    };
    if !local {
        return Ok((StatusCode::NOT_IMPLEMENTED, json!({"error": DOMAIN_UNAVAILABLE})));
    }
    let admission = match signal {
        Signal::Metric => &METRIC_ADMISSION,
        Signal::Feedback => &FEEDBACK_ADMISSION,
    };
    let Ok(_permit) = admission.try_acquire() else {
        return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": signal.busy()})));
    };
    tokio::time::timeout(QUERY_DEADLINE, aggregate(pool, signal, &request))
        .await
        .map_err(|_| signal.deadline())?
}

async fn aggregate(
    pool: &PgPool,
    signal: Signal,
    request: &Request,
) -> Result<(StatusCode, Value), String> {
    let mut transaction = pool.begin().await.map_err(|error| signal.db_error(error))?;
    let result = async {
        sqlx::query("SET TRANSACTION READ ONLY")
            .execute(&mut *transaction)
            .await
            .map_err(|error| signal.db_error(error))?;
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(|error| signal.db_error(error))?;
        fetch(&mut transaction, signal, request).await
    }
    .await;
    let finalized = transaction.rollback().await.map_err(|error| signal.db_error(error));
    match result {
        Ok(response) => {
            finalized?;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "{} aggregate transaction did not close cleanly", signal.label());
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    signal: Signal,
    request: &Request,
) -> Result<(StatusCode, Value), String> {
    let previous_window = request.compare_period.and_then(|period| {
        let common = match signal {
            Signal::Metric => request.metric_filters.as_ref().map(|filters| &filters.common),
            Signal::Feedback => request.feedback_filters.as_ref().map(|filters| &filters.common),
        }?;
        let start_ms = common.start_ms?;
        let end_ms = common.end_ms?;
        Some(shift(start_ms, end_ms, period))
    });
    let comparing = previous_window.is_some();
    let mut binds = Vec::new();
    let current = window_select(signal, request, None, &mut binds)?;
    let mut sql = format!("SELECT {current} AS cur");
    if let Some(window) = previous_window {
        let previous = window_select(signal, request, Some(window), &mut binds)?;
        sql.push_str(&format!(", {previous} AS prev"));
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
    let row = query.fetch_one(transaction).await.map_err(|error| signal.db_error(error))?;
    let cur: Option<Value> = row.try_get("cur").map_err(|error| signal.db_error(error))?;
    let cur = cur.unwrap_or_else(|| json!({}));
    let value = cur.get("value").and_then(Value::as_f64);
    let payload = match signal {
        Signal::Metric => {
            let estimated_cost = cur.get("estimated_cost").and_then(Value::as_f64);
            let cost_unit = cur.get("cost_unit").and_then(Value::as_str);
            let mut payload = json!({
                "value": finite_or_null(value),
                "estimatedCost": finite_or_null(estimated_cost),
                "costUnit": cost_unit.filter(|unit| !unit.is_empty()).map_or(Value::Null, |unit| Value::String(unit.to_owned())),
            });
            if comparing {
                let prev: Option<Value> = row.try_get("prev").map_err(|error| signal.db_error(error))?;
                let prev = prev.unwrap_or_else(|| json!({}));
                let previous_value = prev.get("value").and_then(Value::as_f64);
                let previous_estimated_cost = prev.get("estimated_cost").and_then(Value::as_f64);
                payload["previousValue"] = finite_or_null(previous_value);
                payload["previousEstimatedCost"] = finite_or_null(previous_estimated_cost);
                payload["changePercent"] = change_percent(value, previous_value);
                payload["costChangePercent"] = change_percent(estimated_cost, previous_estimated_cost);
            }
            payload
        }
        Signal::Feedback => {
            let mut payload = json!({"value": finite_or_null(value)});
            if comparing {
                let prev: Option<Value> = row.try_get("prev").map_err(|error| signal.db_error(error))?;
                let previous_value = prev.unwrap_or_else(|| json!({})).get("value").and_then(Value::as_f64);
                payload["previousValue"] = finite_or_null(previous_value);
                payload["changePercent"] = change_percent(value, previous_value);
            }
            payload
        }
    };
    Ok((StatusCode::OK, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric_request(body: Value) -> Request {
        validate(Signal::Metric, Some(body), &json!({})).expect("metric request validates")
    }

    #[test]
    fn missing_body_reports_root_undefined_issue() {
        let Err((status, payload)) = validate(Signal::Feedback, None, &json!({})) else {
            panic!("missing body must fail validation");
        };
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(payload["issues"][0]["field"], json!(""));
        assert_eq!(
            payload["issues"][0]["message"],
            json!("Invalid input: expected object, received undefined")
        );
    }

    #[test]
    fn count_distinct_without_distinct_column_hits_refine() {
        let Err((_, payload)) = validate(
            Signal::Metric,
            Some(json!({"aggregation": "count_distinct", "name": ["m1"]})),
            &json!({}),
        ) else {
            panic!("count_distinct without distinctColumn must fail refine");
        };
        assert_eq!(payload["issues"][0]["field"], json!("distinctColumn"));
        assert_eq!(payload["issues"][0]["message"], json!(DISTINCT_COLUMN_REFINE_ISSUE));
    }

    #[test]
    fn count_distinct_with_allowlisted_column_passes() {
        let request = metric_request(json!({"aggregation": "count_distinct", "name": ["m1"], "distinctColumn": "model"}));
        assert_eq!(request.aggregation, "count_distinct");
        assert_eq!(request.distinct_column, Some("model"));
    }

    #[test]
    fn validation_follows_schema_shape_order() {
        let Err((_, payload)) = validate(
            Signal::Metric,
            Some(json!({"aggregation": "bogus", "name": "not-array", "filters": "nope"})),
            &json!({}),
        ) else {
            panic!("bad body must fail validation");
        };
        let fields: Vec<&str> = payload["issues"]
            .as_array()
            .expect("issues array")
            .iter()
            .map(|issue| issue["field"].as_str().expect("field string"))
            .collect();
        assert_eq!(fields, ["name", "aggregation", "filters"]);
    }

    #[test]
    fn empty_name_array_reports_too_small() {
        let Err((_, payload)) = validate(
            Signal::Metric,
            Some(json!({"aggregation": "sum", "name": []})),
            &json!({}),
        ) else {
            panic!("empty name array must fail validation");
        };
        assert_eq!(payload["issues"][0]["message"], json!("Too small: expected array to have >=1 items"));
    }

    #[test]
    fn body_overlays_query_with_body_winning() {
        let request = validate(
            Signal::Metric,
            Some(json!({"aggregation": "avg", "name": ["body-metric"]})),
            &json!({"name": ["query-metric"], "aggregation": "sum"}),
        )
        .expect("merged request validates");
        assert_eq!(request.names, vec!["body-metric".to_owned()]);
        assert_eq!(request.aggregation, "avg");
    }

    #[test]
    fn query_fills_missing_body_keys() {
        let request = validate(
            Signal::Feedback,
            Some(json!({"aggregation": "count"})),
            &json!({"feedbackType": "thumbs-up"}),
        )
        .expect("merged request validates");
        assert_eq!(request.feedback_type, "thumbs-up");
    }

    #[test]
    fn shift_moves_both_bounds_by_period() {
        assert_eq!(shift(1_700_000_000_000, 1_700_003_600_000, "previous_day"), (1_700_000_000_000 - 86_400_000, 1_700_003_600_000 - 86_400_000));
        assert_eq!(shift(1_700_000_000_000, 1_700_003_600_000, "previous_week"), (1_700_000_000_000 - 604_800_000, 1_700_003_600_000 - 604_800_000));
        assert_eq!(shift(1_700_000_000_000, 1_700_003_600_000, "previous_period"), (1_699_996_400_000, 1_700_000_000_000));
    }

    #[test]
    fn change_percent_zero_previous_is_null() {
        assert_eq!(change_percent(Some(10.0), Some(0.0)), Value::Null);
        assert_eq!(change_percent(None, Some(10.0)), Value::Null);
        assert_eq!(change_percent(Some(150.0), Some(100.0)), json!(50.0));
    }

    #[test]
    fn metric_conditions_carry_kind_baseline_and_value_gate() {
        let request = metric_request(json!({"aggregation": "sum", "name": ["m1"]}));
        let mut binds = Vec::new();
        let conditions = conditions_for(Signal::Metric, &request, None, &mut binds).expect("conditions build");
        assert_eq!(conditions[0], "kind='metric'");
        assert_eq!(conditions[1], BASELINE_CONDITION);
        assert_eq!(conditions[2], MEASURE_GATE_VALUE);
    }

    #[test]
    fn count_distinct_skips_value_gate() {
        let request = metric_request(json!({"aggregation": "count_distinct", "name": ["m1"], "distinctColumn": "name"}));
        let mut binds = Vec::new();
        let conditions = conditions_for(Signal::Metric, &request, None, &mut binds).expect("conditions build");
        assert!(!conditions.contains(&MEASURE_GATE_VALUE.to_owned()));
    }

    #[test]
    fn feedback_conditions_carry_kind_value_gate_and_identity() {
        let request = validate(
            Signal::Feedback,
            Some(json!({"aggregation": "sum", "feedbackType": "thumbs-up", "filters": {"reviewStatus": "reviewed"}})),
            &json!({}),
        )
        .expect("feedback request validates");
        let mut binds = Vec::new();
        let conditions = conditions_for(Signal::Feedback, &request, None, &mut binds).expect("conditions build");
        assert_eq!(conditions[0], "kind='feedback'");
        assert_eq!(conditions[1], BASELINE_CONDITION);
        assert!(conditions.iter().any(|condition| condition == MEASURE_GATE_FEEDBACK));
        assert!(conditions.iter().any(|condition| condition == "payload->>'feedbackType' = $1::text"));
        assert!(conditions.iter().any(|condition| condition == "payload->>'reviewStatus' = $2::text"));
    }
}
