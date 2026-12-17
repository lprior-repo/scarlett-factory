use std::sync::Arc;

use axum::http::header::HeaderMap;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::TryStreamExt;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgArguments, PgPool};
use sqlx::{PgConnection, Query, RawSql, Row};
use tokio::sync::{Semaphore, OwnedSemaphorePermit};
use tokio::time::{timeout, Duration};

use super::factory_hono_query::{pg_array_text, project};
use super::factory_js_text::json_type;
use super::numeric_aggregate::{
    original_timestamp, AggregateError, STATEMENT_TIMEOUT_SQL,
};
use super::observability_date_input::coerce;
use super::observability_score_aggregate::{
    media, scores_filter_validation, time_bound, Bind,
};
use super::observability_storage::observability_schema;

const FILTER_KEYS: [&str; 22] = [
    "name",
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
];

const EQ_PUSH_KEYS: [&str; 21] = [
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
];

const SCORE_TYPED_COLUMNS: [&str; 33] = [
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

const INTERVAL_SECONDS: [(&str, i64); 5] = [
    ("1m", 60),
    ("5m", 300),
    ("15m", 900),
    ("1h", 3600),
    ("1d", 86400),
];

const MAX_BODY_BYTES: usize = 64 * 1024;
const ADMISSION: Semaphore = Semaphore::const_new(2);

pub async fn handle(body: Option<Value>, query: Option<&str>) -> Result<Response, Response> {
    let parsed = match body {
        Some(value) => value,
        None => {
            return Ok(media::bad_request(
                &HeaderMap::new(),
                "Request body is required",
            ));
        }
    };
    let params = super::factory_hono_query::pick_params(
        &parsed,
        &["scorerId", "scoreSource", "interval", "aggregation", "filters", "groupBy"],
        query,
    );
    let scorer_id = params
        .get("scorerId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let interval = params
        .get("interval")
        .and_then(Value::as_str)
        .unwrap_or("1h")
        .to_owned();
    let aggregation = params
        .get("aggregation")
        .and_then(Value::as_str)
        .unwrap_or("avg")
        .to_owned();
    let mut issues: Vec<(String, String)> = Vec::new();
    if scorer_id.is_empty() {
        issues.push(("scorerId".into(), "Required".into()));
    }
    let interval_ok = INTERVAL_SECONDS.iter().any(|(value, _)| *value == interval);
    if !interval_ok {
        issues.push((
            "interval".into(),
            "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"".into(),
        ));
    }
    let aggregation_ok = [
        "sum", "avg", "min", "max", "count", "count_distinct", "last",
    ]
    .contains(&aggregation.as_str());
    if !aggregation_ok {
        issues.push((
            "aggregation".into(),
            "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"".into(),
        ));
    }
    let score_source = params
        .get("scoreSource")
        .and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Array(values) => {
                let text = pg_array_text(
                    &values.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>(),
                );
                Some(text)
            }
            _ => None,
        });
    let filters_value = params.get("filters").cloned().unwrap_or(Value::Null);
    let filter_validation = scores_filter_validation(&filters_value);
    if !filter_validation.issues.is_empty() {
        issues.extend(filter_validation.issues.iter().cloned());
    }
    let group_by_raw = params.get("groupBy").cloned().unwrap_or(Value::Null);
    let group_by: Vec<String> = match &group_by_raw {
        Value::Array(values) => values
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Value::String(text) if !text.is_empty() => vec![text.clone()],
        _ => Vec::new(),
    };
    let group_by_type = json_type(Some(&group_by_raw));
    if !group_by.is_empty() && group_by_type != "array" {
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "groupBy.map is not a function"})),
        )
            .into_response());
    }
    if group_by.is_empty() && group_by_type == "array" {
        return Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "groupBy.map is not a function"})),
        )
            .into_response());
    }
    if !issues.is_empty() {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({"issues": issues.iter().map(|(path, message)| json!({"path": path, "message": message})).collect::<Vec<_>>()})),
        )
            .into_response());
    }
    let pool = match super::observability_storage::local_pool() {
        Some(pool) => pool,
        None => {
            return Ok((
                StatusCode::NOT_IMPLEMENTED,
                Json(json!({"error": "Observability storage domain is not available"})),
            )
                .into_response());
        }
    };
    let _permit = match ADMISSION.acquire().await {
        Ok(permit) => permit,
        Err(_) => {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"error": "Score time series is busy"})),
            )
                .into_response());
        }
    };
    let result = timeout(Duration::from_secs(5), run_query(&pool, &scorer_id, &interval, &aggregation, &score_source, &filters_value, &group_by)).await;
    match result {
        Ok(Ok(response)) => Ok(response),
        Ok(Err(error)) => {
            let message = error_message(&error);
            Ok((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": message})),
            )
                .into_response())
        }
        Err(_) => Ok((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": "Score time series failed"})),
        )
            .into_response()),
    }
}

fn error_message(error: &AggregateError) -> String {
    match error {
        AggregateError::Database { source, .. } => source.to_string(),
        other => format!("{:?}", other),
    }
}

async fn run_query(
    pool: &PgPool,
    scorer_id: &str,
    interval: &str,
    aggregation: &str,
    score_source: &Option<String>,
    filters_value: &Value,
    group_by: &[String],
) -> Result<Response, AggregateError> {
    let mut connection = pool.acquire().await.map_err(|source| AggregateError::Database {
        signal: "score-timeseries-acquire",
        source,
    })?;
    let _guard = connection.acquire().await;
    let bucket_seconds = INTERVAL_SECONDS
        .iter()
        .find(|(value, _)| *value == interval)
        .map(|(_, seconds)| *seconds)
        .unwrap_or(3600);
    let mut conditions = vec!["kind = 'score'".to_owned()];
    let mut binds: Vec<Bind> = Vec::new();
    if let Some(source) = score_source {
        if !source.is_empty() {
            conditions.push(format!(
                "payload ->> 'scoreSource' = ${}",
                binds.len() + 1
            ));
            binds.push(Bind::Text(source.clone()));
        }
    }
    conditions.push(format!(
        "payload ->> 'scorerId' = ${}",
        binds.len() + 1
    ));
    binds.push(Bind::Text(scorer_id.to_owned()));
    append_filter_conditions(&filters_value, &mut conditions, &mut binds)?;
    let mut resolved_groups: Vec<(String, String)> = Vec::new();
    for key in group_by {
        let column = SCORE_TYPED_COLUMNS
            .iter()
            .find(|column| *column == key)
            .ok_or_else(|| AggregateError::LabelKeyCollision(key.clone()))?;
        let expression = format!("payload ->> '{}'", column);
        resolved_groups.push((column.to_owned(), expression));
    }
    let measure = "(payload ->> 'score')::double precision".to_owned();
    let aggregate = aggregation_sql(aggregation, &measure);
    let bucket = format!(
        "to_timestamp(floor(extract(epoch from timestamp) / {}) * {})",
        bucket_seconds, bucket_seconds
    );
    let mut select_parts = vec![format!("{} AS bucket", bucket)];
    for (index, (_, expression)) in resolved_groups.iter().enumerate() {
        select_parts.push(format!("{} AS group_by_{}", expression, index));
    }
    select_parts.push(format!("{} AS \"value\"", aggregate));
    let mut sql = format!(
        "SELECT {} FROM {} WHERE {}",
        select_parts.join(", "),
        observability_schema().events,
        conditions.join(" AND ")
    );
    if !resolved_groups.is_empty() {
        let mut group_parts = vec!["bucket".to_owned()];
        for (index, _) in resolved_groups.iter().enumerate() {
            group_parts.push(format!("group_by_{}", index));
        }
        sql.push_str(&format!(" GROUP BY {}", group_parts.join(", ")));
    }
    sql.push_str(" ORDER BY bucket");
    let mut query = sqlx::query::<&str>(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Array(values) => query.bind(values),
        };
    }
    let rows = query
        .fetch_all(&mut *connection)
        .await
        .map_err(|source| AggregateError::Database {
            signal: "score-timeseries-query",
            source,
        })?;
    let mut series: IndexMap<String, Vec<SeriesPoint>> = IndexMap::new();
    for row in rows {
        let bucket_value: Option<time::OffsetDateTime> = row.get("bucket");
        let value: Option<f64> = row.get("value");
        let bucket_iso = bucket_value
            .map(|value| value.utc().offset().to_string())
            .unwrap_or_default();
        let point = SeriesPoint {
            timestamp: bucket_iso,
            value: numeric_value(value),
        };
        if resolved_groups.is_empty() {
            let name = if let Some(source) = score_source {
                if !source.is_empty() {
                    format!("{}|{}", scorer_id, source)
                } else {
                    scorer_id.to_owned()
                }
            } else {
                scorer_id.to_owned()
            };
            series.entry(name).or_default().push(point);
        } else {
            let mut dim_values = Vec::new();
            for index in 0..resolved_groups.len() {
                let dim: Option<String> = row.get(&format!("group_by_{}", index));
                dim_values.push(dim.unwrap_or_default());
            }
            let name = dim_values
                .iter()
                .map(|value| {
                    if value.is_empty() {
                        String::new()
                    } else {
                        value.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("|");
            series.entry(name).or_default().push(point);
        }
    }
    let series_value: Vec<Value> = series
        .into_iter()
        .map(|(name, points)| {
            json!({"name": name, "points": points})
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({"series": series_value}))).into_response())
}

fn aggregation_sql(aggregation: &str, measure: &str) -> String {
    match aggregation {
        "sum" => format!("SUM({})", measure),
        "avg" => format!("AVG({})", measure),
        "min" => format!("MIN({})", measure),
        "max" => format!("MAX({})", measure),
        "count" => format!("COUNT({})::double precision", measure),
        "last" => format!("(array_agg({} ORDER BY timestamp DESC))[1]", measure),
        _ => format!("SUM({})", measure),
    }
}

fn numeric_value(value: Option<f64>) -> Value {
    let value = value.unwrap_or(0.0);
    match serde_json::Number::from_f64(value) {
        Some(number) => Value::Number(number),
        None => Value::Null,
    }
}

fn append_filter_conditions(
    filters_value: &Value,
    conditions: &mut Vec<String>,
    binds: &mut Vec<Bind>,
) -> Result<(), AggregateError> {
    let filters = filters_value.as_object();
    let filters = match filters {
        Some(filters) => filters,
        None => return Ok(()),
    };
    for key in EQ_PUSH_KEYS {
        if let Some(value) = filters.get(key) {
            match value {
                Value::String(text) if !text.is_empty() => {
                    conditions.push(format!(
                        "payload ->> '{}' = ${}",
                        key,
                        binds.len() + 1
                    ));
                    binds.push(Bind::Text(text.clone()));
                }
                Value::Array(values) => {
                    let texts: Vec<String> = values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    if !texts.is_empty() {
                        conditions.push(format!(
                            "payload ->> '{}' = ANY(${})",
                            key,
                            binds.len() + 1
                        ));
                        binds.push(Bind::Array(texts));
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(source) = filters.get("scoreSource").or(filters.get("source")) {
        if let Some(text) = source.as_str() {
            if !text.is_empty() {
                conditions.push(format!(
                    "payload ->> 'scoreSource' = ${}",
                    binds.len() + 1
                ));
                binds.push(Bind::Text(text.to_owned()));
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct SeriesPoint {
    timestamp: String,
    value: Value,
}

impl serde::Serialize for SeriesPoint {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("timestamp", &self.timestamp)?;
        map.serialize_entry("value", &self.value)?;
        map.end()
    }
}