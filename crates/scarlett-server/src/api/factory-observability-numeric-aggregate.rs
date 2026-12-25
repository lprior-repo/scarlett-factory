//! Native POST aggregate over local metric and feedback rows.
//!
//! Validate metric and feedback aggregate requests against the pinned Scarlett schemas.
//! Body validation precedes raw query fallback for optional parameters. Feedback uses
//! the native numeric JSON `value` rather than Scarlett's promoted `valueNumber` column.

use std::time::Duration;

use chrono::{DateTime, Datelike as _, Utc};
use scarlett_core::decisions::js_date::to_iso_string;
use serde_json::{Value, json};
use tokio::sync::Semaphore;

use super::factory_hono_query::{pg_array_text, project};
use super::observability_date_input::{TIME_CLIP_MS, coerce};
use axum::http::StatusCode;

pub(super) const TABLE: &str = "scarlett_observability_events";
pub(super) const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
pub(super) const QUERY_DEADLINE: Duration = Duration::from_secs(5);
pub(super) const STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
pub(super) const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
pub(super) const MEASURE_GATE_VALUE: &str = "jsonb_typeof(payload->'value')='number'";
pub(super) const MEASURE_GATE_FEEDBACK: &str = "jsonb_typeof(payload->'value')='number'";
pub(super) const COST_SUM_EXPRESSION: &str = "SUM((payload->>'estimatedCost')::double precision) FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number')";
// Match Rust str::trim's Unicode White_Space set; PostgreSQL btrim defaults to spaces.
pub(super) const COST_UNIT_EXPRESSION: &str = r"CASE WHEN COUNT(*) FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number') = COUNT(*) FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number' AND jsonb_typeof(payload->'costUnit')='string' AND length(btrim(payload->>'costUnit', U&'\0009\000a\000b\000c\000d\0020\0085\00a0\1680\2000\2001\2002\2003\2004\2005\2006\2007\2008\2009\200a\2028\2029\202f\205f\3000'))>0) AND COUNT(DISTINCT payload->>'costUnit') FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number')=1 THEN MIN(payload->>'costUnit') FILTER (WHERE jsonb_typeof(payload->'estimatedCost')='number') ELSE NULL END";

const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];
const COMPARE_PERIODS: [&str; 3] = ["previous_period", "previous_day", "previous_week"];
pub(super) const REVIEW_STATUSES: [&str; 2] = ["needs-review", "reviewed"];
/// Entity types accepted by the pinned nativeEnum, in schema order (landed
/// scores aggregate behavior).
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

const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const UNION_ISSUE: &str = "Invalid input";

pub(super) static METRIC_ADMISSION: &Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;
pub(super) static FEEDBACK_ADMISSION: &Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;

#[derive(Debug)]
pub(super) enum Bind {
    Text(String),
    TextArray(Vec<String>),
    Timestamp(DateTime<Utc>),
    Json(Value),
    PercentileArray(Vec<f64>),
}

#[derive(Debug, thiserror::Error)]
pub(super) enum AggregateError {
    #[error("Invalid time value")]
    InvalidTime,
    #[error("time zone displacement out of range: \"{0}\"")]
    TimeZoneDisplacement(String),
    #[error("date/time field value out of range: \"{0}\"")]
    DateFieldOutOfRange(String),
    #[error("invalid input syntax for type timestamp with time zone: \"{0}\"")]
    TimestampSyntax(String),
    #[error("JSON keys collide after PostgreSQL normalization: {0}")]
    LabelKeyCollision(String),
    #[error("{0}")]
    PinnedStorage(String),
    #[error("Missing validated metric dimension")]
    MissingDimension,
    #[error("{signal} aggregate failed: {source}")]
    Database {
        signal: &'static str,
        source: sqlx::Error,
    },
    #[error("{0} aggregate deadline elapsed")]
    Deadline(&'static str),
    #[error("{0}")]
    AdmissionBusy(&'static str),
    #[error("{0}")]
    Readiness(String),
}

impl AggregateError {
    pub(super) fn public_message(&self) -> String {
        match self {
            Self::InvalidTime
            | Self::TimeZoneDisplacement(_)
            | Self::DateFieldOutOfRange(_)
            | Self::TimestampSyntax(_)
            | Self::LabelKeyCollision(_)
            | Self::PinnedStorage(_)
            | Self::AdmissionBusy(_)
            | Self::Readiness(_) => self.to_string(),
            Self::MissingDimension | Self::Database { .. } | Self::Deadline(_) => {
                "Observability aggregate failed".to_owned()
            }
        }
    }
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

    pub(super) fn db_error(self, source: sqlx::Error) -> AggregateError {
        AggregateError::Database {
            signal: self.kind(),
            source,
        }
    }

    pub(super) fn deadline(self) -> AggregateError {
        AggregateError::Deadline(self.kind())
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
    pub(super) fn is_present(&self) -> bool {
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
            Self::QueryStr(text) => static_member(&COMPARE_PERIODS, text),
            Self::QueryArr => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct CommonFilters {
    pub(super) start_ms: Option<i64>,
    pub(super) end_ms: Option<i64>,
    pub(super) start_exclusive: bool,
    pub(super) end_exclusive: bool,
    pub(super) eq: Vec<(String, String)>,
    pub(super) tags: Vec<String>,
}

#[derive(Clone)]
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
    pub(super) distinct_column: Option<&'static str>,
    pub(super) names: Vec<String>,
    pub(super) feedback_type: String,
    pub(super) feedback_source: Option<String>,
    pub(super) compare_period: Option<PeriodSource>,
    pub(super) metric_filters: Option<MetricFilters>,
    pub(super) feedback_filters: Option<FeedbackFilters>,
}

pub(super) fn static_member(members: &[&'static str], name: &str) -> Option<&'static str> {
    members.iter().copied().find(|member| *member == name)
}

pub(super) fn percentile_interval(
    value: Option<&Value>,
    issues: &mut Vec<(String, String)>,
) -> &'static str {
    match value.and_then(Value::as_str) {
        Some(name) => match static_member(&super::observability_analytics::INTERVALS, name) {
            Some(static_name) => static_name,
            None => {
                issues.push((
                    "interval".to_owned(),
                    super::observability_analytics::INTERVAL_ISSUE.to_owned(),
                ));
                "1h"
            }
        },
        None => {
            issues.push((
                "interval".to_owned(),
                super::observability_analytics::INTERVAL_ISSUE.to_owned(),
            ));
            "1h"
        }
    }
}

pub(super) fn root_issue(received: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {received}")}],
        }),
    )
}

pub(super) fn bad_request(issues: Vec<(String, String)>) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": issues.into_iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>(),
        }),
    )
}

pub(super) fn percentile_response<E>(
    rows: &[sqlx::postgres::PgRow],
    percentiles: &[f64],
    overflow_issue: &str,
    map_error: impl FnMut(sqlx::Error) -> E,
) -> Result<(StatusCode, Value), E> {
    let max_buckets = super::observability_analytics::max_buckets(percentiles.len());
    if rows.len() > max_buckets {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": overflow_issue}),
        ));
    }
    let buckets = super::observability_analytics::percentile_buckets(rows, map_error)?;
    Ok((
        StatusCode::OK,
        super::observability_analytics::percentile_series(percentiles, &buckets),
    ))
}

pub(super) use scarlett_core::domain::js_text::json_type_name;

fn string_issue(field: &str, value: Option<&Value>) -> (String, String) {
    let received = value.map_or_else(|| "undefined", json_type_name);
    (
        field.to_owned(),
        format!("Invalid input: expected string, received {received}"),
    )
}

pub(super) fn string_issue_message(value: &Value) -> String {
    format!(
        "Invalid input: expected string, received {}",
        json_type_name(value)
    )
}

pub(super) fn enum_issue(members: &[&'static str]) -> String {
    let list = members
        .iter()
        .map(|member| format!("\"{member}\""))
        .collect::<Vec<_>>()
        .join("|");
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

pub(super) fn optional_enum(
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

pub(super) fn string_array(
    value: &Value,
    field: &str,
    issues: &mut Vec<(String, String)>,
    max: Option<usize>,
) -> Vec<String> {
    let Value::Array(items) = value else {
        issues.push((
            field.to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                json_type_name(value)
            ),
        ));
        return Vec::new();
    };
    if items.is_empty() {
        issues.push((
            field.to_owned(),
            "Too small: expected array to have >=1 items".to_owned(),
        ));
        return Vec::new();
    }
    if let Some(max) = max.filter(|max| items.len() > *max) {
        issues.push((
            field.to_owned(),
            format!("Too big: expected array to have <={max} items"),
        ));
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
                    issues.push((
                        format!("filters.labels.{name}"),
                        string_issue_message(value),
                    ));
                }
            }
            Some(Value::Object(map.clone()))
        }
        Some(other) => {
            issues.push((
                format!("filters.{key}"),
                format!(
                    "Invalid input: expected record, received {}",
                    json_type_name(other)
                ),
            ));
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
                format!(
                    "Invalid input: expected boolean, received {}",
                    json_type_name(other)
                ),
            ));
            false
        }
        None => false,
    }
}

pub(super) fn validate(
    signal: Signal,
    body: Option<Value>,
    raw_query: Option<&str>,
) -> Result<Request, (StatusCode, Value)> {
    let root = match body {
        Some(Value::Object(map)) => map,
        Some(other) => return Err(root_issue(json_type_name(&other))),
        None => return Err(root_issue("undefined")),
    };
    let mut issues: Vec<(String, String)> = Vec::new();
    let mut request = match signal {
        Signal::Metric => validate_metric(&root, &mut issues),
        Signal::Feedback => validate_feedback(&root, &mut issues),
    };
    if matches!(signal, Signal::Metric)
        && request.aggregation == "count_distinct"
        && request.distinct_column.is_none()
        && issues.iter().all(|(field, message)| {
            matches!(
                field.as_str(),
                "name" | "filters.traceIds" | "filters.experimentIds" | "filters.name"
            ) && message.starts_with("Too small:")
        })
    {
        issues.push((
            "distinctColumn".to_owned(),
            DISTINCT_COLUMN_REFINE_ISSUE.to_owned(),
        ));
    }
    if !issues.is_empty() {
        return Err(bad_request(issues));
    }
    apply_query_fallbacks(signal, &mut request, raw_query);
    Ok(request)
}

fn apply_query_fallbacks(signal: Signal, request: &mut Request, raw_query: Option<&str>) {
    let query = project(raw_query, &["comparePeriod", "feedbackSource"]);
    if request.compare_period.is_none() {
        request.compare_period = match query.get("comparePeriod").map(Vec::as_slice) {
            Some([text]) => Some(PeriodSource::QueryStr(text.clone())),
            Some([_, _, ..]) => Some(PeriodSource::QueryArr),
            _ => None,
        };
    }
    if matches!(signal, Signal::Feedback) && request.feedback_source.is_none() {
        request.feedback_source = match query.get("feedbackSource").map(Vec::as_slice) {
            Some([text]) => Some(text.clone()),
            Some(values @ [_, _, ..]) => Some(pg_array_text(values)),
            _ => None,
        };
    }
}

fn validate_metric(
    root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> Request {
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
        match value
            .as_str()
            .and_then(|name| static_member(&DISTINCT_COLUMNS, name))
        {
            Some(column) => Some(column),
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

fn validate_feedback(
    root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> Request {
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
                format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(other)
                ),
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
        compare_period: compare_period.map(PeriodSource::Body),
        metric_filters: None,
        feedback_filters,
    }
}

pub(super) fn validate_metric_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> MetricFilters {
    let parts = validate_common(filters_root, issues);
    let trace_ids = optional_string_array(filters_root, "traceIds", issues, Some(1000));
    let experiment_ids = optional_string_array(filters_root, "experimentIds", issues, Some(1000));
    let names = optional_string_array(filters_root, "name", issues, None);
    let source_raw = string_field_path(filters_root, "source", "filters.source", issues);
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
    let preferred = string_field_path(
        filters_root,
        "feedbackSource",
        "filters.feedbackSource",
        issues,
    );
    let source = string_field_path(filters_root, "source", "filters.source", issues);
    let feedback_source = preferred.or_else(|| source.clone());
    let feedback_user_id = string_field_path(
        filters_root,
        "feedbackUserId",
        "filters.feedbackUserId",
        issues,
    );
    let review_status = filters_root.get("reviewStatus").and_then(|value| {
        let status = value
            .as_str()
            .and_then(|name| static_member(&REVIEW_STATUSES, name));
        if status.is_none() {
            issues.push((
                "filters.reviewStatus".to_owned(),
                enum_issue(&REVIEW_STATUSES),
            ));
        }
        status.map(str::to_owned)
    });
    let common = build_common(&parts, source.as_deref());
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

fn validate_common(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> CommonParts {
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
            parts.start_exclusive = boolean_field(
                range,
                "startExclusive",
                "filters.timestamp.startExclusive",
                issues,
            );
            parts.end_exclusive = boolean_field(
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
    let mut execution_source: Option<String> = None;
    for (key, is_enum) in FILTER_VALIDATION_KEYS {
        let Some(value) = filters_root.get(key) else {
            continue;
        };
        if is_enum {
            match value.as_str() {
                Some(name) if ENTITY_TYPES.contains(&name) => {
                    parts.validated.push((key, name.to_owned()))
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
                    other => {
                        issues.push((format!("filters.tags.{index}"), string_issue_message(other)))
                    }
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
    match coerce(value?) {
        Ok(epoch_ms) => Some(epoch_ms),
        Err(message) => {
            issues.push((field.to_owned(), message.to_owned()));
            None
        }
    }
}

pub(super) enum TimeBound {
    InclusiveStart,
    ExclusiveStart,
    InclusiveEnd,
    ExclusiveEnd,
}

pub(super) fn time_bound(
    binds: &mut Vec<Bind>,
    bound: TimeBound,
    epoch_ms: i64,
) -> Result<String, AggregateError> {
    // Apply the pinned text input's accepted range to the original bound, not
    // to the generated threshold. A last-millisecond upper bound in year 9999
    // has a valid binary threshold at the start of year 10000.
    let original = original_timestamp(epoch_ms)?;
    let threshold = match bound {
        TimeBound::ExclusiveStart | TimeBound::InclusiveEnd => original
            .checked_add_signed(chrono::TimeDelta::milliseconds(1))
            .ok_or(AggregateError::InvalidTime)?,
        TimeBound::InclusiveStart | TimeBound::ExclusiveEnd => original,
    };
    let operator = match bound {
        TimeBound::InclusiveStart | TimeBound::ExclusiveStart => ">=",
        TimeBound::InclusiveEnd | TimeBound::ExclusiveEnd => "<",
    };
    // Half-open thresholds match millisecond membership without changing
    // the stored instant (and remain usable with the raw timestamp index).
    binds.push(Bind::Timestamp(threshold));
    Ok(format!(
        "timestamp {operator} ${}::timestamptz",
        binds.len()
    ))
}

pub(super) fn original_timestamp(epoch_ms: i64) -> Result<DateTime<Utc>, AggregateError> {
    if !(-TIME_CLIP_MS..=TIME_CLIP_MS).contains(&epoch_ms) {
        return Err(AggregateError::InvalidTime);
    }
    match DateTime::from_timestamp_millis(epoch_ms) {
        Some(moment) => match moment.year() {
            1..=9999 => Ok(moment),
            0 => Err(AggregateError::DateFieldOutOfRange(to_iso_string(epoch_ms))),
            -15..=-1 => Err(AggregateError::TimestampSyntax(to_iso_string(epoch_ms))),
            _ => Err(AggregateError::TimeZoneDisplacement(to_iso_string(
                epoch_ms,
            ))),
        },
        None => Err(AggregateError::TimeZoneDisplacement(to_iso_string(
            epoch_ms,
        ))),
    }
}

/// Keep the double intact for the JavaScript JSON encoder at the HTTP boundary.
pub(super) fn finite_or_null(value: Option<f64>) -> Value {
    value
        .and_then(serde_json::Number::from_f64)
        .map_or(Value::Null, Value::Number)
}

pub(super) fn change_percent(current: Option<f64>, previous: Option<f64>) -> Value {
    match (current, previous) {
        (Some(current), Some(previous))
            if previous != 0.0 && current.is_finite() && previous.is_finite() =>
        {
            let delta = current - previous;
            let ratio = if delta.is_finite() {
                delta / previous.abs()
            } else {
                current / previous.abs() - previous / previous.abs()
            };
            finite_or_null(Some(ratio * 100.0))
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

#[cfg(test)]
mod change_percent_tests {
    use super::change_percent;
    use serde_json::{Value, json};

    #[test]
    fn avoids_intermediate_overflow_for_representable_changes() {
        assert_eq!(
            change_percent(Some(f64::MAX), Some(-f64::MAX)),
            json!(200.0)
        );
        assert_eq!(
            change_percent(Some(-f64::MAX), Some(f64::MAX)),
            json!(-200.0)
        );
    }

    #[test]
    fn keeps_undefined_and_unrepresentable_changes_null() {
        assert_eq!(change_percent(None, Some(1.0)), Value::Null);
        assert_eq!(change_percent(Some(1.0), None), Value::Null);
        assert_eq!(change_percent(Some(1.0), Some(0.0)), Value::Null);
        assert_eq!(change_percent(Some(f64::INFINITY), Some(1.0)), Value::Null);
        assert_eq!(change_percent(Some(1.0), Some(f64::NAN)), Value::Null);
        assert_eq!(change_percent(Some(f64::MAX), Some(1.0)), Value::Null);
    }

    #[test]
    fn preserves_ordinary_and_near_equal_changes() {
        assert_eq!(change_percent(Some(110.0), Some(100.0)), json!(10.0));
        assert_eq!(change_percent(Some(-90.0), Some(-100.0)), json!(10.0));
        assert_eq!(change_percent(Some(0.0), Some(100.0)), json!(-100.0));
        assert_eq!(change_percent(Some(1.0), Some(1.0)), json!(0.0));
        let near = f64::from_bits(f64::MAX.to_bits() - 1);
        assert_eq!(
            change_percent(Some(f64::MAX), Some(near)),
            json!((f64::MAX - near) / near.abs() * 100.0)
        );
    }
}
