use serde_json::{Value, json};

#[cfg(test)]
mod admission_tests {
    use super::wait_for_admission;
    use std::time::Duration;
    use tokio::sync::Semaphore;

    #[tokio::test]
    async fn queued_request_enters_after_capacity_is_released() {
        let semaphore = Semaphore::new(1);
        let held = semaphore.acquire().await;
        let waiting = wait_for_admission(&semaphore, Duration::from_secs(1));
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        drop(held);
        assert!(waiting.await.is_ok());
    }

    #[tokio::test]
    async fn request_deadline_bounds_admission_wait() {
        let semaphore = Semaphore::new(1);
        let held = semaphore.acquire().await;
        let waiting = wait_for_admission(&semaphore, Duration::from_millis(10));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), waiting)
                .await
                .is_ok_and(|result| result.is_err())
        );
        drop(held);
    }

    #[tokio::test]
    async fn cancelling_waiter_drops_its_queue_entry() {
        let semaphore = Semaphore::new(1);
        let held = semaphore.acquire().await;
        {
            let waiting = wait_for_admission(&semaphore, Duration::from_secs(1));
            tokio::pin!(waiting);
            assert!(futures_util::poll!(&mut waiting).is_pending());
        }
        drop(held);
        assert!(semaphore.try_acquire().is_ok());
    }
}

#[cfg(test)]
pub(super) async fn assert_queued_admission_busy(
    router: &axum::Router,
    path: &str,
    body: &'static str,
    expected: serde_json::Value,
) -> Result<(), Box<dyn std::error::Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use tower::ServiceExt as _;

    let request = Request::post(path)
        .header(header::HOST, "localhost")
        .header("origin", "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))?;
    let permits = OBSERVABILITY_ADMISSION
        .acquire_many(OBSERVABILITY_ADMISSION_LIMIT as u32)
        .await?;
    tokio::time::pause();
    let response = router.clone().oneshot(request);
    tokio::pin!(response);
    assert!(futures_util::poll!(&mut response).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(5)).await;
    let response = response.await;
    tokio::time::resume();
    drop(permits);
    let response = response?;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok()),
        Some("1")
    );
    let payload: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    assert_eq!(payload, expected);
    Ok(())
}

pub(super) enum AdmissionReply<T> {
    Complete(T),
    Busy(T),
}

pub(super) const OBSERVABILITY_ADMISSION_LIMIT: usize = 2;
pub(super) const OBSERVABILITY_ADMISSION_WAIT: std::time::Duration =
    std::time::Duration::from_secs(10);
pub(super) static OBSERVABILITY_ADMISSION: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(OBSERVABILITY_ADMISSION_LIMIT);

pub(super) async fn wait_for_admission(
    semaphore: &tokio::sync::Semaphore,
    request_deadline: std::time::Duration,
) -> Result<(tokio::sync::SemaphorePermit<'_>, tokio::time::Instant), ()> {
    let deadline = tokio::time::Instant::now() + OBSERVABILITY_ADMISSION_WAIT.min(request_deadline);
    let permit = tokio::time::timeout_at(deadline, semaphore.acquire())
        .await
        .map_err(|_| ())?
        .map_err(|_| ())?;
    Ok((permit, deadline))
}

use super::observability_numeric_aggregate::finite_or_null;
pub(super) use super::observability_score_filters::{
    ENTITY_TYPE_ISSUE, ENTITY_TYPES, FILTER_VALIDATION_KEYS, PUSH_EQ_KEYS, UNION_ISSUE,
    json_type_name, root_issue, static_member, string_issue, string_issue_message,
};

pub(super) fn validate_percentiles(
    value: Option<&Value>,
    issues: &mut Vec<(String, String)>,
) -> Vec<f64> {
    let mut percentiles = Vec::new();
    match value {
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
    percentiles
}

pub(super) const AGGREGATION_ISSUE: &str =
    r#"Invalid option: expected one of "sum"|"avg"|"min"|"max"|"count"|"count_distinct"|"last""#;
pub(super) const INTERVAL_ISSUE: &str =
    r#"Invalid option: expected one of "1m"|"5m"|"15m"|"1h"|"1d""#;

pub(super) const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";
pub(super) const GROUP_BY_INVALID_PREFIX: &str = "Invalid groupBy column(s): ";
pub(super) const GROUP_BY_THROW: &str = "groupBy.map is not a function";
pub(super) const COMPARE_PERIOD_ISSUE: &str =
    r#"Invalid option: expected one of "previous_period"|"previous_day"|"previous_week""#;
pub(super) const COMPARE_PERIODS: [&str; 3] = ["previous_period", "previous_day", "previous_week"];
pub(super) const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];

pub(super) const REVIEW_STATUS_ISSUE: &str =
    r#"Invalid option: expected one of "needs-review"|"reviewed""#;

pub(super) const FEEDBACK_GROUP_BY_COLUMNS: [&str; 35] = [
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

pub(super) const SCORE_GROUP_BY_COLUMNS: [&str; 33] = [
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

pub(super) fn aggregate_numeric_expression(aggregation: &str, measure: &str) -> &'static str {
    match aggregation {
        "avg" => match measure {
            "measure" => "AVG(measure)",
            "score" => "AVG((payload->>'score')::double precision)",
            "feedback" => "AVG((payload->>'value')::double precision)",
            _ => "AVG((payload->>'value')::double precision)",
        },
        "min" => match measure {
            "measure" => "MIN(measure)",
            "score" => "MIN((payload->>'score')::double precision)",
            "feedback" => "MIN((payload->>'value')::double precision)",
            _ => "MIN((payload->>'value')::double precision)",
        },
        "max" => match measure {
            "measure" => "MAX(measure)",
            "score" => "MAX((payload->>'score')::double precision)",
            "feedback" => "MAX((payload->>'value')::double precision)",
            _ => "MAX((payload->>'value')::double precision)",
        },
        "count" => match measure {
            "measure" => "COUNT(measure)::double precision",
            "score" => "COUNT((payload->>'score')::double precision)::double precision",
            "feedback" => "COUNT((payload->>'value')::double precision)::double precision",
            _ => "COUNT((payload->>'value')::double precision)::double precision",
        },
        "last" => match measure {
            "measure" => "(array_agg(measure ORDER BY timestamp DESC))[1]",
            "score" => "(payload->>'score')::double precision",
            "feedback" => {
                "(array_agg((payload->>'value')::double precision ORDER BY timestamp DESC))[1]"
            }
            _ => "(array_agg((payload->>'value')::double precision ORDER BY timestamp DESC))[1]",
        },
        "count_distinct" => match measure {
            "measure" => "COUNT(DISTINCT measure)::double precision",
            "score" => "COUNT(DISTINCT (payload->>'score')::double precision)::double precision",
            "feedback" => "COUNT(DISTINCT (payload->>'value')::double precision)::double precision",
            _ => "COUNT(DISTINCT (payload->>'value')::double precision)::double precision",
        },
        _ => match measure {
            "measure" => "SUM(measure)",
            "score" => "SUM((payload->>'score')::double precision)",
            "feedback" => "SUM((payload->>'value')::double precision)",
            _ => "SUM((payload->>'value')::double precision)",
        },
    }
}

pub(super) const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];

pub(super) const MAX_PERCENTILES: usize = 4096;
pub(super) const MAX_PERCENTILE_POINTS: usize = 100_000;
pub(super) const MAX_TIMESERIES_POINTS: usize = 20_000;
pub(super) const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_TRANSFER_BYTES: usize = 8 * 1024 * 1024;
pub(super) const MAX_DIMENSION_CHARS: usize = 4096;
pub(super) const MAX_GROUP_BY_KEYS: usize = 16;
pub(super) const DISTINCT_COLUMN_ISSUE: &str = r#"Invalid option: expected one of "entityType"|"entityName"|"parentEntityType"|"parentEntityName"|"rootEntityType"|"rootEntityName"|"name"|"provider"|"model"|"environment"|"executionSource"|"serviceName"|"threadId"|"resourceId""#;
pub(super) const DISTINCT_COLUMNS: [&str; 14] = [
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
pub(super) const TYPED_METRIC_COLUMNS: [&str; 33] = [
    "metricId",
    "timestamp",
    "name",
    "value",
    "provider",
    "model",
    "estimatedCost",
    "costUnit",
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

pub(super) fn max_buckets(percentiles: usize) -> usize {
    MAX_PERCENTILE_POINTS / percentiles.max(1)
}
/// A bucket's start time and its value for each requested percentile.
pub(super) type PercentileBucket = (String, Vec<Option<f64>>);

pub(super) fn percentile_buckets<E>(
    rows: &[sqlx::postgres::PgRow],
    mut map_error: impl FnMut(sqlx::Error) -> E,
) -> Result<Vec<PercentileBucket>, E> {
    use chrono::{DateTime, Utc};
    use sqlx::Row;

    let mut buckets = Vec::with_capacity(rows.len());
    for row in rows {
        let bucket: DateTime<Utc> = row.try_get("bucket").map_err(&mut map_error)?;
        let values: Vec<Option<f64>> = row.try_get("values").map_err(&mut map_error)?;
        buckets.push((bucket.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(), values));
    }
    Ok(buckets)
}
#[allow(clippy::too_many_arguments)]
pub(super) fn encode_breakdown_groups<E>(
    rows: &[sqlx::postgres::PgRow],
    resolved: &[String],
    zone: Option<scarlett_runtime::observation::observe::observer_datetime::ObserverZone>,
    response_byte_budget: usize,
    overflow_issue: &str,
    mut db_error: impl FnMut(sqlx::Error) -> E,
    mut write_group: impl FnMut(&Value, &mut String),
    mut encode_group: impl FnMut(
        &sqlx::postgres::PgRow,
        &[String],
        Option<scarlett_runtime::observation::observe::observer_datetime::ObserverZone>,
    ) -> Result<Result<Value, &'static str>, E>,
) -> Result<(axum::http::StatusCode, Vec<u8>), E> {
    use axum::http::StatusCode;
    use sqlx::Row;

    if let Some(first) = rows.first()
        && first
            .try_get::<bool, _>("overflow")
            .map_err(&mut db_error)?
    {
        let mut body = String::new();
        scarlett_core::contracts::js_json::write_js_value(
            &json!({"error": overflow_issue}),
            &mut body,
        );
        return Ok((StatusCode::INTERNAL_SERVER_ERROR, body.into_bytes()));
    }
    let mut body = String::from("{\"groups\":[");
    for (index, row) in rows.iter().enumerate() {
        let group = match encode_group(row, resolved, zone)? {
            Ok(group) => group,
            Err(error) => {
                let mut body = String::new();
                scarlett_core::contracts::js_json::write_js_value(
                    &json!({"error": error}),
                    &mut body,
                );
                return Ok((StatusCode::SERVICE_UNAVAILABLE, body.into_bytes()));
            }
        };
        if index != 0 {
            body.push(',');
        }
        write_group(&group, &mut body);
        if body.len() > response_byte_budget - 2 {
            let mut body = String::new();
            scarlett_core::contracts::js_json::write_js_value(
                &json!({"error": overflow_issue}),
                &mut body,
            );
            return Ok((StatusCode::INTERNAL_SERVER_ERROR, body.into_bytes()));
        }
    }
    body.push_str("]}");
    Ok((StatusCode::OK, body.into_bytes()))
}

pub(super) fn percentile_series(
    percentiles: &[f64],
    buckets: &[(String, Vec<Option<f64>>)],
) -> Value {
    let mut series = Vec::with_capacity(percentiles.len());
    for (index, percentile) in percentiles.iter().enumerate() {
        let mut points = Vec::with_capacity(buckets.len());
        for (bucket, values) in buckets {
            let value = values.get(index).copied().flatten().unwrap_or(0.0);
            points.push(json!({
                "timestamp": bucket,
                "value": finite_or_null(Some(value)),
            }));
        }
        series.push(json!({
            "percentile": finite_or_null(Some(*percentile)),
            "points": points,
        }));
    }
    json!({"series": series})
}

pub(super) fn interval_seconds(interval: &str) -> i64 {
    match interval {
        "1m" => 60,
        "5m" => 300,
        "15m" => 900,
        "1h" => 3600,
        "1d" => 86400,
        _ => 3600,
    }
}

pub(super) fn bucket_expression(seconds: i64) -> String {
    format!("to_timestamp(floor(extract(epoch FROM timestamp) / {seconds}) * {seconds})")
}

pub(super) fn millisecond_bucket_expression(seconds: i64) -> String {
    format!("floor(extract(epoch FROM timestamp) / {seconds}) * {seconds} * 1000")
}

pub(super) fn encode(payload: &Value) -> String {
    let mut body = String::new();
    scarlett_core::contracts::js_json::write_js_value(payload, &mut body);
    body
}

pub(super) fn outside_date_domain(expression: &str) -> String {
    use super::observability_date_input::TIME_CLIP_MS;
    format!("{expression} NOT BETWEEN -{TIME_CLIP_MS} AND {TIME_CLIP_MS}")
}

pub(super) fn masked_date_projection(expression: &str, alias: &str) -> String {
    format!("CASE WHEN NOT date_out_of_range THEN ({expression})::bigint END AS {alias}")
}

pub(super) enum DimensionKind {
    Timestamp,
    Numeric,
    Text,
}

pub(super) struct GroupedDimension<'a> {
    pub expression: &'a str,
    pub kind: DimensionKind,
}

pub(super) fn grouped_timeseries_query<'a>(
    table: &str,
    bucket: &str,
    aggregate: &str,
    conditions: &[String],
    dimensions: impl IntoIterator<Item = (&'a str, &'a str)>,
    numeric_dimension: &str,
) -> String {
    let dimensions = dimensions
        .into_iter()
        .map(|(key, expression)| GroupedDimension {
            expression,
            kind: if key == "timestamp" {
                DimensionKind::Timestamp
            } else if key == numeric_dimension {
                DimensionKind::Numeric
            } else {
                DimensionKind::Text
            },
        });
    grouped_query(
        table,
        bucket,
        aggregate,
        conditions,
        dimensions,
        &[],
        &[],
        &[],
        &[],
        MAX_DIMENSION_CHARS,
        MAX_TIMESERIES_POINTS,
        MAX_TRANSFER_BYTES,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn grouped_query<'a>(
    table: &str,
    bucket: &str,
    aggregate: &str,
    conditions: &[String],
    dimensions: impl IntoIterator<Item = GroupedDimension<'a>>,
    extra_select: &[String],
    extra_projection: &[String],
    extra_lengths: &[String],
    extra_oversized: &[String],
    max_dimension_chars: usize,
    max_total_points: usize,
    max_transfer_bytes: usize,
) -> String {
    let mut select = vec![
        format!("{bucket} AS bucket_start"),
        format!("{aggregate} AS aggregation_value"),
    ];
    select.extend_from_slice(extra_select);
    let mut grouping = vec!["bucket_start".to_owned()];
    let mut projected = vec![
        masked_date_projection("bucket_start", "bucket_ms"),
        "aggregation_value".to_owned(),
    ];
    projected.extend_from_slice(extra_projection);
    let mut lengths = if extra_lengths.is_empty() {
        vec!["0::bigint".to_owned()]
    } else {
        extra_lengths.to_vec()
    };
    let mut oversized = if extra_oversized.is_empty() {
        vec!["false".to_owned()]
    } else {
        extra_oversized.to_vec()
    };
    let mut invalid_dates = vec![outside_date_domain("bucket_start")];
    for (index, dimension) in dimensions.into_iter().enumerate() {
        let alias = format!("group_by_{index}");
        select.push(format!("{} AS {alias}", dimension.expression));
        grouping.push(alias.clone());
        match dimension.kind {
            DimensionKind::Timestamp => {
                let millis = format!("floor(extract(epoch FROM {alias}) * 1000)");
                invalid_dates.push(outside_date_domain(&millis));
                projected.push(masked_date_projection(&millis, &alias));
            }
            DimensionKind::Numeric => projected.push(alias),
            DimensionKind::Text => {
                lengths.push(format!("COALESCE(octet_length({alias}), 0)::bigint"));
                oversized.push(format!(
                    "COALESCE(length({alias}) > {max_dimension_chars}, false)"
                ));
                projected.push(format!(
                    "CASE WHEN NOT (dimension_overflow OR point_overflow OR transfer_overflow) THEN {alias} END AS {alias}"
                ));
            }
        }
    }
    projected.extend(
        [
            "dimension_overflow",
            "point_overflow",
            "transfer_overflow",
            "date_out_of_range",
        ]
        .map(str::to_owned),
    );
    format!(
        "WITH grouped AS MATERIALIZED (\
            SELECT {select} FROM {table} WHERE {conditions} \
            GROUP BY {grouping} ORDER BY bucket_start LIMIT {limit}\
        ), bounded AS (\
            SELECT grouped.*, bool_or({oversized}) OVER () AS dimension_overflow,\
            count(*) OVER () > {max_total_points} AS point_overflow, \
            bool_or({invalid_dates}) OVER () AS date_out_of_range, \
            sum({lengths}) OVER () > {max_transfer_bytes} AS transfer_overflow FROM grouped\
        ) SELECT {projected} FROM bounded ORDER BY bucket_start",
        table = table,
        select = select.join(", "),
        conditions = conditions.join(" AND "),
        grouping = grouping.join(", "),
        limit = max_total_points + 1,
        oversized = oversized.join(" OR "),
        invalid_dates = invalid_dates.join(" OR "),
        lengths = lengths.join(" + "),
        projected = projected.join(", "),
    )
}
use super::observability_numeric_aggregate::{
    AggregateError, QUERY_DEADLINE, STATEMENT_TIMEOUT_SQL,
};
use axum::http::StatusCode;

pub(super) struct TimeSeriesLimits {
    pub admission: &'static tokio::sync::Semaphore,
    pub busy: &'static str,
    pub dimensions: &'static str,
    pub response: &'static str,
    pub unavailable: &'static str,
}

impl TimeSeriesLimits {
    pub(super) async fn execute<D>(
        &self,
        pool: &sqlx::PgPool,
        local: bool,
        group_by_string: bool,
        resolve: impl FnOnce() -> Result<Vec<D>, AggregateError>,
        fetch: impl AsyncFnOnce(
            &mut sqlx::PgConnection,
            &[D],
        ) -> Result<(StatusCode, Value), AggregateError>,
    ) -> Result<(StatusCode, String), AggregateError> {
        use super::observability_numeric_aggregate::DOMAIN_UNAVAILABLE;
        let reject = |status, message: &str| Ok((status, encode(&json!({"error": message}))));
        if !local {
            return reject(StatusCode::NOT_IMPLEMENTED, DOMAIN_UNAVAILABLE);
        }
        if group_by_string {
            return reject(StatusCode::INTERNAL_SERVER_ERROR, GROUP_BY_THROW);
        }
        let dimensions = resolve()?;
        if dimensions.len() > MAX_GROUP_BY_KEYS {
            return reject(StatusCode::SERVICE_UNAVAILABLE, self.dimensions);
        }
        let (_permit, deadline) = wait_for_admission(self.admission, QUERY_DEADLINE)
            .await
            .map_err(|_| AggregateError::AdmissionBusy(self.busy))?;
        let query = self.read_only(pool, async |conn| fetch(conn, &dimensions).await);
        let (status, payload) = tokio::time::timeout_at(deadline, query)
            .await
            .map_err(|_| AggregateError::Deadline("timeseries"))??;
        let encoded = encode(&payload);
        if encoded.len() > MAX_RESPONSE_BYTES {
            return reject(StatusCode::SERVICE_UNAVAILABLE, self.response);
        }
        Ok((status, encoded))
    }

    async fn read_only<T>(
        &self,
        pool: &sqlx::PgPool,
        fetch: impl AsyncFnOnce(&mut sqlx::PgConnection) -> Result<T, AggregateError>,
    ) -> Result<T, AggregateError> {
        use sqlx::Connection;
        let classify = |error| classify_timeseries_error(error, self.unavailable);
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
            fetch(&mut transaction).await
        }
        .await;
        let finalized = transaction.rollback().await.map_err(classify);
        let response = result?;
        finalized?;
        connection.return_to_pool().await;
        Ok(response)
    }
}

pub(super) fn classify_timeseries_error(
    source: sqlx::Error,
    storage_unavailable: &str,
) -> super::observability_numeric_aggregate::AggregateError {
    use super::observability_numeric_aggregate::AggregateError;

    match &source {
        sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) => {
            AggregateError::Readiness(storage_unavailable.to_owned())
        }
        sqlx::Error::Database(db)
            if matches!(
                db.code().as_deref(),
                Some("57014") | Some("53300") | Some("57P01") | Some("57P02") | Some("57P03")
            ) =>
        {
            AggregateError::Readiness(storage_unavailable.to_owned())
        }
        _ => AggregateError::Database {
            signal: "timeseries",
            source,
        },
    }
}
