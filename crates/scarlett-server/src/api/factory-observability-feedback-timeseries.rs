use std::collections::HashMap;

use axum::http::StatusCode;
use futures_util::TryStreamExt;
use scarlett_core::contracts::js_json::write_js_value;
use scarlett_core::decisions::js_date::to_iso_string;
use scarlett_runtime::observation::observe::observer_datetime::{
    ObserverDateError, format_js_date_string_in_zone, js_date_zone,
};
use serde_json::{Value, json};
use sqlx::{Connection, Row, postgres::PgPool};
use tokio::sync::Semaphore;
use tokio::time::Duration;

use super::factory_hono_query::{pg_array_text, project};
use super::factory_js_text::{js_number_string, json_type};
use super::observability_analytics::{
    AGGREGATION_ISSUE, AGGREGATIONS, GROUP_BY_INVALID_PREFIX, GROUP_BY_THROW, GROUP_BY_TOO_SMALL,
    INTERVAL_ISSUE, INTERVALS, MAX_DIMENSION_CHARS, MAX_GROUP_BY_KEYS, MAX_RESPONSE_BYTES,
    MAX_TIMESERIES_POINTS as MAX_TOTAL_POINTS, MAX_TRANSFER_BYTES, classify_timeseries_error,
    encode, interval_seconds, json_type_name, millisecond_bucket_expression, root_issue,
    static_member, string_issue,
};
use super::observability_feedback_percentiles::{
    FeedbackFilters, feedback_conditions, validate_feedback_filters,
};
use super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, finite_or_null,
};
use super::observability_score_filters::{Bind, EXECUTION_SOURCE_PROJECTION};
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const STORAGE_UNAVAILABLE: &str = "Feedback time series storage unavailable";
const BUSY_MESSAGE: &str = "Feedback time series is busy";
const GROUP_BY_BUDGET: &str = "Feedback time series groupBy dimension budget exceeded";
const RESPONSE_BUDGET: &str = "Feedback time series result exceeds the response budget";
const DIMENSION_BUDGET: &str = "Feedback time series dimension exceeds the maximum length";
const TRANSFER_BUDGET: &str = "Feedback time series result exceeds the database transfer budget";
const POINT_BUDGET: &str = "Feedback time series result exceeds the point limit";
const DATE_DOMAIN: &str = "Feedback time series date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str =
    "Feedback time series date label is not available in the process time zone";

#[cfg(test)]
#[derive(Clone)]
pub(super) struct FeedbackTimeSeriesZone(pub &'static str);

const FEEDBACK_MEASURE: &str = "CASE WHEN jsonb_typeof(payload->'value')='number' AND abs((payload->'value')::numeric) <= 1.7976931348623157e308 THEN (payload->>'value')::double precision END";
const FEEDBACK_SOURCE_PROJECTION: &str = "COALESCE(payload->>'feedbackSource', payload->>'source')";
const QUERY_DEADLINE: Duration = Duration::from_secs(5);

static ADMISSION: Semaphore = Semaphore::const_new(2);

const TYPED_GROUP_BY_KEYS: [&str; 35] = super::observability_analytics::FEEDBACK_GROUP_BY_COLUMNS;

struct ResolvedDim {
    key: String,
    expression: String,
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
    let (status, payload) = tokio::time::timeout(
        QUERY_DEADLINE,
        timeseries(pool, &validated, &resolved, process_time_zone),
    )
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

fn resolve_group_by(keys: &[String]) -> Result<Vec<ResolvedDim>, AggregateError> {
    let mut resolved: Vec<ResolvedDim> = Vec::with_capacity(keys.len());
    for key in keys {
        if !TYPED_GROUP_BY_KEYS.contains(&key.as_str()) {
            return Err(AggregateError::PinnedStorage(format!(
                "{}{key}",
                GROUP_BY_INVALID_PREFIX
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
    let seconds = interval_seconds(validated.interval_key);
    let bucket_expression = millisecond_bucket_expression(seconds);
    let aggregate_expression = match validated.aggregation {
        "sum" | "count_distinct" => format!("SUM({FEEDBACK_MEASURE})"),
        "avg" => format!("AVG({FEEDBACK_MEASURE})"),
        "min" => format!("MIN({FEEDBACK_MEASURE})"),
        "max" => format!("MAX({FEEDBACK_MEASURE})"),
        "count" => format!("COUNT({FEEDBACK_MEASURE})::double precision"),
        _ => format!("(array_agg({FEEDBACK_MEASURE} ORDER BY timestamp DESC))[1]"),
    };
    let mut conditions: Vec<String> = Vec::new();
    let mut binds: Vec<Bind> = Vec::new();
    feedback_conditions(
        &mut conditions,
        &mut binds,
        &validated.feedback_type,
        validated.feedback_source.as_deref(),
        validated.filters.as_ref(),
    )?;
    let select_sql = super::observability_analytics::grouped_timeseries_query(
        "scarlett_observability_events",
        &bucket_expression,
        &aggregate_expression,
        &conditions,
        resolved
            .iter()
            .map(|dimension| (dimension.key.as_str(), dimension.expression.as_str())),
        "valueNumber",
    );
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
    let timestamp_zone = resolved
        .iter()
        .any(|dim| dim.key == "timestamp")
        .then(|| js_date_zone(process_time_zone));
    let mut stream = query.fetch(&mut *transaction);
    let mut points: Vec<Value> = Vec::new();
    let mut series: Vec<Value> = Vec::new();
    let mut series_index: HashMap<String, usize> = HashMap::new();
    let mut cumulative_bytes: usize = 0;
    let mut scratch = String::new();
    while let Some(row) = stream.try_next().await.map_err(classify)? {
        if row
            .try_get::<bool, _>("dimension_overflow")
            .map_err(classify)?
        {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": DIMENSION_BUDGET}),
            ));
        }
        if row.try_get::<bool, _>("point_overflow").map_err(classify)? {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": POINT_BUDGET}),
            ));
        }
        if row
            .try_get::<bool, _>("transfer_overflow")
            .map_err(classify)?
        {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": TRANSFER_BUDGET}),
            ));
        }
        if row
            .try_get::<bool, _>("date_out_of_range")
            .map_err(classify)?
        {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": DATE_DOMAIN}),
            ));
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
                        return Err(AggregateError::PinnedStorage(
                            "Missing feedback time series date zone".to_owned(),
                        ));
                    };
                    let label = match format_js_date_string_in_zone(millis, zone) {
                        Ok(label) => label,
                        Err(ObserverDateError::Domain(_)) => {
                            return Ok((
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"error": DATE_DOMAIN}),
                            ));
                        }
                        Err(ObserverDateError::Zone(_)) => {
                            return Ok((
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"error": DATE_LABEL_UNAVAILABLE}),
                            ));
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
        if let Some(points) = series
            .get_mut(index)
            .and_then(|series| series["points"].as_array_mut())
        {
            points.push(point);
        } else {
            return Err(AggregateError::PinnedStorage(
                "Invalid feedback time series state".to_owned(),
            ));
        }
    }
    if resolved.is_empty() {
        let name = match validated.source_display.as_deref().or_else(|| {
            validated
                .feedback_source
                .as_deref()
                .filter(|source| !source.is_empty())
        }) {
            Some(source) => format!("{}|{source}", validated.feedback_type),
            None => validated.feedback_type.clone(),
        };
        series.push(json!({"name": name, "points": points}));
    }
    Ok((StatusCode::OK, json!({"series": series})))
}

fn classify(source: sqlx::Error) -> AggregateError {
    classify_timeseries_error(source, STORAGE_UNAVAILABLE)
}
