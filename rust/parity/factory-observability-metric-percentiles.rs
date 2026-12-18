use super::observability_numeric_aggregate::{
    AggregateError, MetricFilters, STATEMENT_TIMEOUT_SQL, finite_or_null, validate_metric_filters,
};
use super::observability_numeric_aggregate_query::{
    normalized_labels_expression, repair_labels_for_pg,
};
use super::observability_score_filters::{
    BASELINE_CONDITION, Bind, EXECUTION_SOURCE_PROJECTION, json_type_name, root_issue,
    static_member, string_issue, time_bound,
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const MAX_PERCENTILES: usize = 4096;
const MAX_TOTAL_POINTS: usize = 100_000;
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, String), AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok((status, encode(&payload)));
    };
    let request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, payload)) => return Ok((status, encode(&payload))),
    };
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            encode(&json!({"error": DOMAIN_UNAVAILABLE})),
        ));
    }
    if request.percentiles.len() > MAX_PERCENTILES {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Metric percentiles resource limit exceeded: too many percentiles"})),
        ));
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Metric percentiles is busy"})),
        ));
    };
    let (status, payload) = tokio::time::timeout(QUERY_DEADLINE, percentiles(pool, &request))
        .await
        .map_err(|_| AggregateError::Deadline("metric percentiles"))??;
    Ok((status, encode(&payload)))
}

struct Validated {
    name: String,
    percentiles: Vec<f64>,
    interval: &'static str,
    filters: Option<MetricFilters>,
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let name = match root.get("name") {
        Some(Value::String(value)) => value.clone(),
        other => {
            issues.push(string_issue("name", other));
            String::new()
        }
    };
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
        Some(Value::Object(filters_root)) => Some(validate_metric_filters(filters_root, &mut issues)),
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
        name,
        percentiles,
        interval,
        filters,
    })
}

fn push_eq(binds: &mut Vec<Bind>, conditions: &mut Vec<String>, key: &str, value: &str) {
    binds.push(Bind::Text(value.to_owned()));
    let column = if key == "executionSource" {
        EXECUTION_SOURCE_PROJECTION.to_owned()
    } else {
        format!("payload->>'{key}'")
    };
    conditions.push(format!("{column} = ${}::text", binds.len()));
}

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

fn bucket_expression(seconds: i64) -> String {
    format!("to_timestamp(floor(extract(epoch FROM timestamp) / {seconds}) * {seconds})")
}

async fn percentiles(
    pool: &PgPool,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
    let mut connection = pool.acquire().await.map_err(db_error)?;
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
            connection.return_to_pool().await;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Metric percentiles transaction did not close cleanly");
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
    let max_buckets = MAX_TOTAL_POINTS / request.percentiles.len().max(1);
    if rows.len() > max_buckets {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Metric percentiles result exceeds the response budget"}),
        ));
    }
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

fn percentile_select(request: &Validated, binds: &mut Vec<Bind>) -> Result<String, AggregateError> {
    let mut conditions: Vec<String> = vec![
        "kind='metric'".to_owned(),
        BASELINE_CONDITION.to_owned(),
    ];
    binds.push(Bind::Text(request.name.clone()));
    conditions.push(format!("payload->>'name' = ${}::text", binds.len()));
    if let Some(filters) = &request.filters {
        let common = &filters.common;
        if let Some(start_ms) = common.start_ms {
            conditions.push(time_bound(binds, start_ms, common.start_exclusive, true)?);
        }
        if let Some(end_ms) = common.end_ms {
            conditions.push(time_bound(binds, end_ms, common.end_exclusive, false)?);
        }
        for (key, value) in &common.eq {
            push_eq(binds, &mut conditions, key, value);
        }
        if !common.tags.is_empty() {
            binds.push(Bind::Json(json!(common.tags)));
            conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
        }
        if !filters.trace_ids.is_empty() {
            binds.push(Bind::TextArray(filters.trace_ids.clone()));
            conditions.push(format!(
                "payload->>'traceId' = ANY(${}::text[])",
                binds.len()
            ));
        }
        if !filters.experiment_ids.is_empty() {
            binds.push(Bind::TextArray(filters.experiment_ids.clone()));
            conditions.push(format!(
                "payload->>'experimentId' = ANY(${}::text[])",
                binds.len()
            ));
        }
        match filters.names.as_slice() {
            [] => {}
            [name] => {
                binds.push(Bind::Text(name.clone()));
                conditions.push(format!("payload->>'name' = ${}::text", binds.len()));
            }
            names => {
                binds.push(Bind::TextArray(names.to_vec()));
                conditions.push(format!(
                    "payload->>'name' = ANY(${}::text[])",
                    binds.len()
                ));
            }
        }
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
            let bound_labels = repair_labels_for_pg(labels)?;
            binds.push(Bind::Json(bound_labels));
            conditions.push(format!(
                "{} @> ${}::jsonb",
                normalized_labels_expression(),
                binds.len()
            ));
        }
    }
    let seconds = interval_seconds(request.interval);
    let bucket = bucket_expression(seconds);
    let max_buckets = MAX_TOTAL_POINTS / request.percentiles.len().max(1);
    let percentile_bind = binds.len() + 1;
    binds.push(Bind::PercentileArray(request.percentiles.clone()));
    Ok(format!(
        "SELECT {bucket} AS bucket, COALESCE(percentile_cont(${percentile_bind}::float8[]) WITHIN GROUP (
             ORDER BY CASE WHEN jsonb_typeof(payload->'value') IN ('number', 'string')
                           THEN (payload->>'value')::double precision END
         ), ARRAY[]::float8[]) AS \"values\" FROM {TABLE} WHERE {} GROUP BY bucket ORDER BY bucket LIMIT {}",
        conditions.join(" AND "),
        max_buckets + 1
    ))
}

fn encode(payload: &Value) -> String {
    let mut body = String::new();
    mastra_contracts::js_json::write_js_value(payload, &mut body);
    body
}

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "metric percentiles",
        source,
    }
}