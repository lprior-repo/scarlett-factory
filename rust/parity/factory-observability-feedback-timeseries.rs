use std::collections::HashMap;

use axum::http::StatusCode;
use factory_decisions::js_date::to_iso_string;
use futures_util::TryStreamExt;
use mastra_contracts::js_json::write_js_value;
use mastra_om::observe::observer_datetime::{
    ObserverDateError, format_js_date_string_in_zone, js_date_zone,
};
use serde_json::{Value, json};
use sqlx::{Connection, Row, postgres::PgPool};
use tokio::sync::Semaphore;
use tokio::time::Duration;

use super::factory_hono_query::{pg_array_text, project};
use super::factory_js_text::{js_number_string, json_type};
use super::observability_date_input::TIME_CLIP_MS;
use super::observability_numeric_aggregate::{
    STATEMENT_TIMEOUT_SQL, AggregateError, finite_or_null,
};
use super::observability_score_filters::{
    BASELINE_CONDITION, Bind, ENTITY_TYPE_ISSUE, ENTITY_TYPES, EXECUTION_SOURCE_PROJECTION,
    FILTER_VALIDATION_KEYS, Filters, PUSH_EQ_KEYS, UNION_ISSUE, apply_filters, boolean_field,
    coerce_epoch_ms, json_type_name, root_issue, static_member, string_issue, string_issue_message,
    time_bound,
};

const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const REVIEW_STATUS_ISSUE: &str = "Invalid option: expected one of \"needs-review\"|\"reviewed\"";
const GROUP_BY_THROW: &str = "groupBy.map is not a function";
const GROUP_BY_COLUMN_THROW: &str = "Invalid groupBy column(s): ";
const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const STORAGE_UNAVAILABLE: &str = "Feedback time series storage unavailable";
const BUSY_MESSAGE: &str = "Feedback time series is busy";
const GROUP_BY_BUDGET: &str = "Feedback time series groupBy dimension budget exceeded";
const RESPONSE_BUDGET: &str = "Feedback time series result exceeds the response budget";
const DIMENSION_BUDGET: &str = "Feedback time series dimension exceeds the maximum length";
const TRANSFER_BUDGET: &str = "Feedback time series result exceeds the database transfer budget";
const POINT_BUDGET: &str = "Feedback time series result exceeds the point limit";
const DATE_DOMAIN: &str = "Feedback time series date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str = "Feedback time series date label is not available in the process time zone";

#[cfg(test)]
#[derive(Clone)]
pub(super) struct FeedbackTimeSeriesZone(pub &'static str);

const FEEDBACK_MEASURE: &str = "CASE WHEN jsonb_typeof(payload->'value')='number' AND abs((payload->'value')::numeric) <= 1.7976931348623157e308 THEN (payload->>'value')::double precision END";
const FEEDBACK_MEASURE_GATE: &str = "jsonb_typeof(payload->'value')='number' AND abs((payload->'value')::numeric) <= 1.7976931348623157e308";
const FEEDBACK_SOURCE_PROJECTION: &str = "COALESCE(payload->>'feedbackSource', payload->>'source')";
const FEEDBACK_SOURCE_EQ_PROJECTION: &str =
    "COALESCE(payload->>'feedbackSource', payload->>'source', '')";
const FEEDBACK_REVIEW_STATUS_PROJECTION: &str = "COALESCE(payload->>'reviewStatus', 'needs-review')";
const QUERY_DEADLINE: Duration = Duration::from_secs(5);
const MAX_TOTAL_POINTS: usize = 20_000;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRANSFER_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIMENSION_CHARS: usize = 4096;
const MAX_GROUP_BY_KEYS: usize = 16;

static ADMISSION: Semaphore = Semaphore::const_new(2);

const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];
const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];
const REVIEW_STATUSES: [&str; 2] = ["needs-review", "reviewed"];
const TYPED_GROUP_BY_KEYS: [&str; 35] = [
    "feedbackId",
    "timestamp",
    "feedbackSource",
    "feedbackType",
    "valueString",
    "valueNumber",
    "comment",
    "feedbackUserId",
    "sourceId",
    "reviewStatus",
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

struct ResolvedDim {
    key: String,
    expression: String,
}

enum FeedbackTypeFilter {
    Single(String),
    Multiple(Vec<String>),
}

struct FeedbackFilters {
    inner: Filters,
    feedback_type: Option<FeedbackTypeFilter>,
    feedback_source: Option<String>,
    feedback_user_id: Option<String>,
    review_status: Option<String>,
}

struct Validated {
    feedback_type: String,
    feedback_source: Option<String>,
    source_display: Option<String>,
    interval_key: &'static str,
    aggregation: &'static str,
    filters: Option<FeedbackFilters>,
    group_by: Vec<String>,
    group_by_string: bool,
}

pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    local: bool,
    process_time_zone: Option<&str>,
) -> Result<(StatusCode, String), AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(json_type(body.as_ref()));
        return Ok((status, encode(&payload)));
    };
    let mut validated = match validate_body(&root) {
        Ok(validated) => validated,
        Err((status, payload)) => return Ok((status, encode(&payload))),
    };
    apply_query_fallbacks(&mut validated, query);
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            encode(&json!({"error": DOMAIN_UNAVAILABLE})),
        ));
    }
    if validated.group_by_string {
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            encode(&json!({"error": GROUP_BY_THROW})),
        ));
    }
    let resolved = resolve_group_by(&validated.group_by)?;
    if resolved.len() > MAX_GROUP_BY_KEYS {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error": GROUP_BY_BUDGET})),
        ));
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error": BUSY_MESSAGE})),
        ));
    };
    let (status, payload) =
        tokio::time::timeout(QUERY_DEADLINE, timeseries(pool, &validated, &resolved, process_time_zone))
            .await
            .map_err(|_| AggregateError::Deadline("timeseries"))??;
    let encoded = encode(&payload);
    if encoded.len() > MAX_RESPONSE_BYTES {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error": RESPONSE_BUDGET})),
        ));
    }
    Ok((status, encoded))
}

fn apply_query_fallbacks(validated: &mut Validated, query: Option<&str>) {
    let projection = project(query, &["feedbackSource", "groupBy"]);
    if validated.feedback_source.is_none() {
        if let Some(values) = projection.get("feedbackSource") {
            match values.as_slice() {
                [single] => validated.feedback_source = Some(single.clone()),
                _ => {
                    validated.source_display = Some(values.join(","));
                    validated.feedback_source = Some(pg_array_text(values));
                }
            }
        }
    }
    if validated.group_by.is_empty() {
        if let Some(values) = projection.get("groupBy") {
            match values.as_slice() {
                [single] if single.is_empty() => {}
                [_] => validated.group_by_string = true,
                _ => validated.group_by = values.clone(),
            }
        }
    }
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let feedback_type = match root.get("feedbackType") {
        Some(Value::String(feedback_type)) => feedback_type.clone(),
        other => {
            issues.push(string_issue("feedbackType", other));
            String::new()
        }
    };
    let feedback_source = match root.get("feedbackSource") {
        Some(Value::String(source)) => Some(source.clone()),
        None => None,
        other => {
            issues.push(string_issue("feedbackSource", other));
            None
        }
    };
    let interval_key = match root.get("interval") {
        Some(Value::String(interval)) => match INTERVALS
            .iter()
            .copied()
            .find(|member| *member == interval.as_str())
        {
            Some(member) => member,
            None => {
                issues.push(("interval".to_owned(), INTERVAL_ISSUE.to_owned()));
                "1h"
            }
        },
        Some(_) => {
            issues.push(("interval".to_owned(), INTERVAL_ISSUE.to_owned()));
            "1h"
        }
        None => {
            issues.push(("interval".to_owned(), INTERVAL_ISSUE.to_owned()));
            "1h"
        }
    };
    let aggregation = match root.get("aggregation") {
        Some(Value::String(aggregation)) => match AGGREGATIONS
            .iter()
            .copied()
            .find(|member| *member == aggregation.as_str())
        {
            Some(member) => member,
            None => {
                issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
                "avg"
            }
        },
        Some(_) => {
            issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
            "avg"
        }
        None => {
            issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
            "avg"
        }
    };
    let filters = match root.get("filters") {
        Some(Value::Object(filters)) => Some(validate_feedback_filters(filters, &mut issues)),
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
        None => None,
    };
    let mut group_by: Vec<String> = Vec::new();
    match root.get("groupBy") {
        Some(Value::Array(items)) => {
            if items.is_empty() {
                issues.push(("groupBy".to_owned(), GROUP_BY_TOO_SMALL.to_owned()));
            }
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(key) => group_by.push(key.clone()),
                    other => issues.push((
                        format!("groupBy.{index}"),
                        format!(
                            "Invalid input: expected string, received {}",
                            json_type_name(other)
                        ),
                    )),
                }
            }
        }
        Some(Value::Null) => issues.push((
            "groupBy".to_owned(),
            "Invalid input: expected array, received null".to_owned(),
        )),
        Some(other) => issues.push((
            "groupBy".to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                json_type_name(other)
            ),
        )),
        None => {}
    }
    if !issues.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues.into_iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>()}),
        ));
    }
    Ok(Validated {
        feedback_type,
        feedback_source,
        source_display: None,
        interval_key,
        aggregation,
        filters,
        group_by,
        group_by_string: false,
    })
}

fn validate_feedback_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> FeedbackFilters {
    let mut start_ms = None;
    let mut end_ms = None;
    let mut start_exclusive = false;
    let mut end_exclusive = false;
    match filters_root.get("timestamp") {
        None => {}
        Some(Value::Object(range)) => {
            start_ms = coerce_epoch_ms(range.get("start"), "filters.timestamp.start", issues);
            end_ms = coerce_epoch_ms(range.get("end"), "filters.timestamp.end", issues);
            start_exclusive = boolean_field(
                range,
                "startExclusive",
                "filters.timestamp.startExclusive",
                issues,
            );
            end_exclusive = boolean_field(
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
    let mut tags: Vec<String> = Vec::new();
    match filters_root.get("tags") {
        None => {}
        Some(Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(tag) => tags.push(tag.clone()),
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
    let preferred = string_field_path(filters_root, "feedbackSource", "filters.feedbackSource", issues);
    let source = string_field_path(filters_root, "source", "filters.source", issues);
    let feedback_source = preferred.or_else(|| source.clone());
    let feedback_user_id =
        string_field_path(filters_root, "feedbackUserId", "filters.feedbackUserId", issues);
    let review_status = filters_root.get("reviewStatus").and_then(|value| {
        let status = value
            .as_str()
            .and_then(|name| static_member(&REVIEW_STATUSES, name));
        if status.is_none() {
            issues.push(("filters.reviewStatus".to_owned(), REVIEW_STATUS_ISSUE.to_owned()));
        }
        status.map(str::to_owned)
    });
    let mut eq: Vec<(String, String)> = Vec::new();
    for key in PUSH_EQ_KEYS {
        if let Some((_, value)) = validated.iter().find(|(name, _)| *name == key) {
            eq.push((key.to_owned(), value.clone()));
        }
    }
    if let Some(resolved) = execution_source.as_deref().or(source.as_deref()) {
        eq.push(("executionSource".to_owned(), resolved.to_owned()));
    }
    FeedbackFilters {
        inner: Filters {
            start_ms,
            end_ms,
            start_exclusive,
            end_exclusive,
            eq,
            tags,
            scorer_filter: None,
            score_source: None,
            metadata: None,
        },
        feedback_type,
        feedback_source,
        feedback_user_id,
        review_status,
    }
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

fn resolve_group_by(keys: &[String]) -> Result<Vec<ResolvedDim>, AggregateError> {
    let mut resolved: Vec<ResolvedDim> = Vec::with_capacity(keys.len());
    for key in keys {
        if !TYPED_GROUP_BY_KEYS.contains(&key.as_str()) {
            return Err(AggregateError::PinnedStorage(format!(
                "{GROUP_BY_COLUMN_THROW}{key}"
            )));
        }
        let expression = match key.as_str() {
            "timestamp" => "timestamp".to_owned(),
            "valueNumber" => FEEDBACK_MEASURE.to_owned(),
            "feedbackId" => "id".to_owned(),
            "feedbackSource" => FEEDBACK_SOURCE_PROJECTION.to_owned(),
            "executionSource" => EXECUTION_SOURCE_PROJECTION.to_owned(),
            _ => format!("payload->>'{key}'"),
        };
        resolved.push(ResolvedDim {
            key: key.clone(),
            expression,
        });
    }
    Ok(resolved)
}

async fn timeseries(
    pool: &PgPool,
    validated: &Validated,
    resolved: &[ResolvedDim],
    process_time_zone: Option<&str>,
) -> Result<(StatusCode, Value), AggregateError> {
    let mut connection = pool.acquire().await.map_err(classify)?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(classify)?;
    let result = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(classify)?;
        fetch(&mut transaction, validated, resolved, process_time_zone).await
    }
    .await;
    let finalized = transaction.rollback().await.map_err(classify);
    match result {
        Ok(response) => {
            finalized?;
            connection.return_to_pool().await;
            Ok(response)
        }
        Err(error) => Err(error),
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    validated: &Validated,
    resolved: &[ResolvedDim],
    process_time_zone: Option<&str>,
) -> Result<(StatusCode, Value), AggregateError> {
    let seconds = match validated.interval_key {
        "1m" => 60,
        "5m" => 300,
        "15m" => 900,
        "1d" => 86400,
        _ => 3600,
    };
    let bucket_expression =
        format!("floor(extract(epoch FROM timestamp) / {seconds}) * {seconds} * 1000");
    let aggregate_expression = match validated.aggregation {
        "sum" | "count_distinct" => format!("SUM({FEEDBACK_MEASURE})"),
        "avg" => format!("AVG({FEEDBACK_MEASURE})"),
        "min" => format!("MIN({FEEDBACK_MEASURE})"),
        "max" => format!("MAX({FEEDBACK_MEASURE})"),
        "count" => format!("COUNT({FEEDBACK_MEASURE})::double precision"),
        _ => format!("(array_agg({FEEDBACK_MEASURE} ORDER BY timestamp DESC))[1]"),
    };
    let mut conditions: Vec<String> = vec![
        "kind='feedback'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        FEEDBACK_MEASURE_GATE.to_owned(),
    ];
    let mut binds: Vec<Bind> = Vec::new();
    binds.push(Bind::Text(validated.feedback_type.clone()));
    conditions.push(format!("payload->>'feedbackType' = ${}::text", binds.len()));
    if let Some(source) = &validated.feedback_source {
        binds.push(Bind::Text(source.clone()));
        conditions.push(format!("{FEEDBACK_SOURCE_EQ_PROJECTION} = ${}::text", binds.len()));
    }
    if let Some(filters) = &validated.filters {
        if let Some(start_ms) = filters.inner.start_ms {
            conditions.push(time_bound(
                &mut binds,
                start_ms,
                filters.inner.start_exclusive,
                true,
            )?);
        }
        if let Some(end_ms) = filters.inner.end_ms {
            conditions.push(time_bound(
                &mut binds,
                end_ms,
                filters.inner.end_exclusive,
                false,
            )?);
        }
        apply_filters(&mut conditions, &mut binds, &filters.inner);
        match &filters.feedback_type {
            Some(FeedbackTypeFilter::Single(value)) => {
                binds.push(Bind::Text(value.clone()));
                conditions.push(format!("payload->>'feedbackType' = ${}::text", binds.len()));
            }
            Some(FeedbackTypeFilter::Multiple(ids)) if !ids.is_empty() => {
                binds.push(Bind::TextArray(ids.clone()));
                conditions.push(format!(
                    "payload->>'feedbackType' = ANY(${0}::text[])",
                    binds.len()
                ));
            }
            _ => {}
        }
        if let Some(source) = filters
            .feedback_source
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            binds.push(Bind::Text(source.to_owned()));
            conditions.push(format!("{FEEDBACK_SOURCE_EQ_PROJECTION} = ${}::text", binds.len()));
        }
        if let Some(user_id) = filters
            .feedback_user_id
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            binds.push(Bind::Text(user_id.to_owned()));
            conditions.push(format!("payload->>'feedbackUserId' = ${}::text", binds.len()));
        }
        if let Some(status) = &filters.review_status {
            binds.push(Bind::Text(status.clone()));
            conditions.push(format!("{FEEDBACK_REVIEW_STATUS_PROJECTION} = ${}::text", binds.len()));
        }
    }
    let select_sql = grouped_query(&bucket_expression, &aggregate_expression, &conditions, resolved);
    let mut query = sqlx::query(&select_sql);
    for bind in &binds {
        query = match bind {
            Bind::Text(value) => query.bind(value.clone()),
            Bind::TextArray(values) => query.bind(values.clone()),
            Bind::Timestamp(value) => query.bind(*value),
            Bind::Json(value) => query.bind(value.clone()),
            Bind::PercentileArray(values) => query.bind(values.clone()),
        };
    }
    let timestamp_zone = resolved.iter().any(|dim| dim.key == "timestamp")
        .then(|| js_date_zone(process_time_zone));
    let mut stream = query.fetch(&mut *transaction);
    let mut points: Vec<Value> = Vec::new();
    let mut series: Vec<Value> = Vec::new();
    let mut series_index: HashMap<String, usize> = HashMap::new();
    let mut cumulative_bytes: usize = 0;
    let mut scratch = String::new();
    while let Some(row) = stream.try_next().await.map_err(classify)? {
        if row.try_get::<bool, _>("dimension_overflow").map_err(classify)? {
            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": DIMENSION_BUDGET})));
        }
        if row.try_get::<bool, _>("point_overflow").map_err(classify)? {
            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": POINT_BUDGET})));
        }
        if row.try_get::<bool, _>("transfer_overflow").map_err(classify)? {
            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": TRANSFER_BUDGET})));
        }
        if row.try_get::<bool, _>("date_out_of_range").map_err(classify)? {
            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": DATE_DOMAIN})));
        }
        let bucket: i64 = row.try_get("bucket_ms").map_err(classify)?;
        let value: Option<f64> = row.try_get("aggregation_value").map_err(classify)?;
        let point = json!({
            "timestamp": to_iso_string(bucket),
            "value": finite_or_null(Some(value.unwrap_or(0.0))),
        });
        scratch.clear();
        write_js_value(&point, &mut scratch);
        cumulative_bytes += scratch.len();
        if cumulative_bytes > MAX_RESPONSE_BYTES {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": RESPONSE_BUDGET}),
            ));
        }
        if resolved.is_empty() {
            points.push(point);
            continue;
        }
        let mut name_parts: Vec<String> = Vec::with_capacity(resolved.len());
        let mut raw_tuple: Vec<Value> = Vec::with_capacity(resolved.len());
        for (index, dim) in resolved.iter().enumerate() {
            let alias = format!("group_by_{index}");
            match dim.key.as_str() {
                "timestamp" => {
                    let millis: i64 = row.try_get(alias.as_str()).map_err(classify)?;
                    let Some(zone) = timestamp_zone else {
                        return Err(AggregateError::PinnedStorage("Missing feedback time series date zone".to_owned()));
                    };
                    let label = match format_js_date_string_in_zone(millis, zone) {
                        Ok(label) => label,
                        Err(ObserverDateError::Domain(_)) => {
                            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": DATE_DOMAIN})));
                        }
                        Err(ObserverDateError::Zone(_)) => {
                            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": DATE_LABEL_UNAVAILABLE})));
                        }
                    };
                    name_parts.push(label);
                    raw_tuple.push(json!(millis));
                }
                "valueNumber" => {
                    let value: Option<f64> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(value.map_or_else(String::new, js_number_string));
                    raw_tuple.push(finite_or_null(value));
                }
                _ => {
                    let text: Option<String> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(text.clone().unwrap_or_default());
                    raw_tuple.push(text.map_or(Value::Null, |text| json!(text)));
                }
            }
        }
        let key = Value::Array(raw_tuple).to_string();
        let index = match series_index.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let name = Value::String(name_parts.join("|"));
                scratch.clear();
                write_js_value(&name, &mut scratch);
                cumulative_bytes += scratch.len();
                if cumulative_bytes > MAX_RESPONSE_BYTES {
                    return Ok((
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({"error": RESPONSE_BUDGET}),
                    ));
                }
                let index = series.len();
                series.push(json!({"name": name, "points": Vec::<Value>::new()}));
                *entry.insert(index)
            }
        };
        if let Some(points) = series.get_mut(index).and_then(|series| series["points"].as_array_mut()) {
            points.push(point);
        } else {
            return Err(AggregateError::PinnedStorage("Invalid feedback time series state".to_owned()));
        }
    }
    if resolved.is_empty() {
        let name = match validated.source_display.as_deref().or_else(|| {
            validated.feedback_source.as_deref().filter(|source| !source.is_empty())
        }) {
            Some(source) => format!("{}|{source}", validated.feedback_type),
            None => validated.feedback_type.clone(),
        };
        series.push(json!({"name": name, "points": points}));
    }
    Ok((StatusCode::OK, json!({"series": series})))
}

fn grouped_query(
    bucket: &str,
    aggregate: &str,
    conditions: &[String],
    dimensions: &[ResolvedDim],
) -> String {
    let mut select = vec![format!("{bucket} AS bucket_start"), format!("{aggregate} AS aggregation_value")];
    let mut grouping = vec!["bucket_start".to_owned()];
    let mut projected = vec![masked_date_projection("bucket_start", "bucket_ms"), "aggregation_value".to_owned()];
    let mut lengths = vec!["0::bigint".to_owned()];
    let mut oversized = vec!["false".to_owned()];
    let mut invalid_dates = vec![outside_date_domain("bucket_start")];
    for (index, dim) in dimensions.iter().enumerate() {
        let alias = format!("group_by_{index}");
        select.push(format!("{} AS {alias}", dim.expression));
        grouping.push(alias.clone());
        match dim.key.as_str() {
            "timestamp" => {
                let millis = format!("floor(extract(epoch FROM {alias}) * 1000)");
                invalid_dates.push(outside_date_domain(&millis));
                projected.push(masked_date_projection(&millis, &alias));
            }
            "valueNumber" => projected.push(alias),
            _ => {
                lengths.push(format!("COALESCE(octet_length({alias}), 0)::bigint"));
                oversized.push(format!("COALESCE(length({alias}) > {MAX_DIMENSION_CHARS}, false)"));
                projected.push(format!("CASE WHEN NOT (dimension_overflow OR point_overflow OR transfer_overflow) THEN {alias} END AS {alias}"));
            }
        }
    }
    projected.extend(["dimension_overflow", "point_overflow", "transfer_overflow", "date_out_of_range"].map(str::to_owned));
    format!(
        "WITH grouped AS MATERIALIZED (\
            SELECT {select} FROM scarlett_observability_events WHERE {conditions} \
            GROUP BY {grouping} ORDER BY bucket_start LIMIT {limit}\
        ), bounded AS (\
            SELECT grouped.*, bool_or({oversized}) OVER () AS dimension_overflow,\
            count(*) OVER () > {MAX_TOTAL_POINTS} AS point_overflow, \
            bool_or({invalid_dates}) OVER () AS date_out_of_range, \
            sum({lengths}) OVER () > {MAX_TRANSFER_BYTES} AS transfer_overflow FROM grouped\
        ) SELECT {projected} FROM bounded ORDER BY bucket_start",
        select = select.join(", "),
        conditions = conditions.join(" AND "),
        grouping = grouping.join(", "),
        limit = MAX_TOTAL_POINTS + 1,
        oversized = oversized.join(" OR "),
        invalid_dates = invalid_dates.join(" OR "),
        lengths = lengths.join(" + "),
        projected = projected.join(", "),
    )
}

fn outside_date_domain(expression: &str) -> String {
    format!("{expression} NOT BETWEEN -{TIME_CLIP_MS} AND {TIME_CLIP_MS}")
}

fn masked_date_projection(expression: &str, alias: &str) -> String {
    format!("CASE WHEN NOT date_out_of_range THEN ({expression})::bigint END AS {alias}")
}

fn classify(source: sqlx::Error) -> AggregateError {
    match &source {
        sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) => readiness(),
        sqlx::Error::Database(db)
            if matches!(
                db.code().as_deref(),
                Some("57014") | Some("53300") | Some("57P01") | Some("57P02") | Some("57P03")
            ) =>
        {
            readiness()
        }
        _ => AggregateError::Database {
            signal: "timeseries",
            source,
        },
    }
}

fn readiness() -> AggregateError {
    AggregateError::Readiness(STORAGE_UNAVAILABLE.to_owned())
}

fn encode(payload: &Value) -> String {
    let mut body = String::new();
    write_js_value(payload, &mut body);
    body
}