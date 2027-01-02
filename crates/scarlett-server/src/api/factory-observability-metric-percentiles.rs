use super::observability_analytics::{
    MAX_PERCENTILES, bucket_expression, encode, interval_seconds, json_type_name, max_buckets,
    root_issue, string_issue, validate_percentiles,
};
use super::observability_numeric_aggregate::{
    AggregateError, Bind, DOMAIN_UNAVAILABLE, MetricFilters, QUERY_DEADLINE, STATEMENT_TIMEOUT_SQL,
    TABLE, original_timestamp, percentile_interval, validate_metric_filters,
};
use super::observability_numeric_aggregate_query::{
    normalized_labels_expression, push_eq, repair_labels_for_pg,
};
use super::observability_scope::ObservabilityScope;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};

static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;

fn metric_time_bound(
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
    binds.push(Bind::Timestamp(original_timestamp(epoch_ms)?));
    Ok(format!(
        "timestamp {operator} ${}::timestamptz",
        binds.len()
    ))
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, String)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            status,
            encode(&payload),
        )));
    };
    let request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, payload)) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete((
                status,
                encode(&payload),
            )));
        }
    };
    let Some(scope) = scope else {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            encode(&json!({"error": DOMAIN_UNAVAILABLE})),
        )));
    };
    if request.percentiles.len() > MAX_PERCENTILES {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(
                &json!({"error":"Metric percentiles resource limit exceeded: too many percentiles"}),
            ),
        )));
    }
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Metric percentiles is busy"})),
        )));
    };
    let (status, payload) = tokio::time::timeout_at(deadline, percentiles(pool, scope, &request))
        .await
        .map_err(|_| AggregateError::Deadline("metric percentiles"))??;
    Ok(super::observability_analytics::AdmissionReply::Complete((
        status,
        encode(&payload),
    )))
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
    let percentiles = validate_percentiles(root.get("percentiles"), &mut issues);
    let interval = percentile_interval(root.get("interval"), &mut issues);
    let filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => {
            Some(validate_metric_filters(filters_root, &mut issues))
        }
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
        return Err(super::observability_numeric_aggregate::bad_request(issues));
    }
    Ok(Validated {
        name,
        percentiles,
        interval,
        filters,
    })
}

async fn percentiles(
    pool: &PgPool,
    scope: &ObservabilityScope,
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
        fetch(&mut transaction, scope, request).await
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
    scope: &ObservabilityScope,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
    let mut binds: Vec<Bind> = Vec::new();
    let sql = percentile_select(scope, request, &mut binds)?;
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
    super::observability_numeric_aggregate::percentile_response(
        &rows,
        &request.percentiles,
        "Metric percentiles result exceeds the response budget",
        db_error,
    )
}

fn percentile_select(
    scope: &ObservabilityScope,
    request: &Validated,
    binds: &mut Vec<Bind>,
) -> Result<String, AggregateError> {
    let mut conditions: Vec<String> = vec!["kind='metric'".to_owned(), scope.event_predicate("")];
    binds.push(Bind::Text(request.name.clone()));
    conditions.push(format!("payload->>'name' = ${}::text", binds.len()));
    if let Some(filters) = &request.filters {
        let common = &filters.common;
        if let Some(start_ms) = common.start_ms {
            conditions.push(metric_time_bound(
                binds,
                start_ms,
                common.start_exclusive,
                true,
            )?);
        }
        if let Some(end_ms) = common.end_ms {
            conditions.push(metric_time_bound(
                binds,
                end_ms,
                common.end_exclusive,
                false,
            )?);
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
                conditions.push(format!("payload->>'name' = ANY(${}::text[])", binds.len()));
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
    let bucket = bucket_expression(interval_seconds(request.interval));
    let max_buckets = max_buckets(request.percentiles.len());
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

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "metric percentiles",
        source,
    }
}
