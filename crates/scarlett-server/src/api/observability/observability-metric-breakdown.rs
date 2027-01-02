use axum::http::StatusCode;
use scarlett_core::contracts::js_json::write_js_value;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_js_text::js_number_string;
use super::observability_analytics::{
    AGGREGATIONS, GROUP_BY_TOO_SMALL as GROUP_BY_MIN_ISSUE,
    TYPED_METRIC_COLUMNS as METRIC_TYPED_COLUMNS, encode,
};
use super::observability_numeric_aggregate::{
    AggregateError, Bind, COST_SUM_EXPRESSION, COST_UNIT_EXPRESSION, DOMAIN_UNAVAILABLE,
    MetricFilters, QUERY_DEADLINE, Request, STATEMENT_TIMEOUT_SQL, Signal, enum_issue,
    json_type_name, optional_enum, root_issue, static_member, string_array, string_issue_message,
    validate_metric_filters,
};
use super::observability_numeric_aggregate_query::{
    EXECUTION_SOURCE_PROJECTION, conditions_for, normalized_labels_expression, value_expression,
};
use super::observability_scope::ObservabilityScope;
use super::observability_score_breakdown::date::{self, parse_timestamp_text};
use scarlett_runtime::observation::observe::observer_datetime::{ObserverDateError, js_date_zone};
use tokio::sync::Semaphore;

// Breakdown counts identities; time series and aggregate count dimensions.
const DISTINCT_COLUMNS: [&str; 14] = [
    "traceId",
    "spanId",
    "experimentId",
    "entityType",
    "entityId",
    "entityName",
    "userId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "organizationId",
    "id",
];
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const TABLE: &str = "scarlett_observability_events";
const MAX_GROUPS: usize = 1024;
const MAX_DIMENSIONS: usize = 16;
const TRANSFER_BUDGET: usize = 2 * 1024 * 1024;
const RESPONSE_BUDGET: usize = 8 * 1024 * 1024;
const LIMIT_MESSAGE: &str = "Metric breakdown result exceeds the response budget";
static ADMISSION: &Semaphore = &super::observability_analytics::OBSERVABILITY_ADMISSION;

struct Validated {
    names: Vec<String>,
    group_by: Vec<String>,
    aggregation: &'static str,
    distinct_column: Option<&'static str>,
    filters: Option<MetricFilters>,
    limit: Option<i64>,
    order_direction: &'static str,
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
    process_time_zone: Option<&str>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Vec<u8>)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        let received = body.as_ref().map_or("undefined", json_type_name);
        let (status, value) = root_issue(received);
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            respond(status, value),
        ));
    };
    let validated = match validate_body(&root) {
        Ok(validated) => validated,
        Err((status, value)) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                respond(status, value),
            ));
        }
    };
    let Some(scope) = scope else {
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            respond(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error": DOMAIN_UNAVAILABLE}),
            ),
        ));
    };
    if validated.group_by.len() > MAX_DIMENSIONS {
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            respond(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": LIMIT_MESSAGE}),
            ),
        ));
    }
    let (admission, deadline) =
        match super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await {
            Ok(admission) => admission,
            Err(_) => {
                return Ok(super::observability_analytics::AdmissionReply::Busy(
                    respond(
                        StatusCode::SERVICE_UNAVAILABLE,
                        json!({"error": "Metric breakdown is busy"}),
                    ),
                ));
            }
        };
    let request = Request {
        aggregation: validated.aggregation,
        distinct_column: validated.distinct_column,
        names: validated.names.clone(),
        feedback_type: String::new(),
        feedback_source: None,
        compare_period: None,
        metric_filters: validated.filters.clone(),
        feedback_filters: None,
    };
    let outcome = tokio::time::timeout_at(
        deadline,
        breakdown(pool, scope, &request, &validated, process_time_zone),
    )
    .await
    .map_err(|_| AggregateError::Deadline("metric breakdown"))??;
    drop(admission);
    Ok(super::observability_analytics::AdmissionReply::Complete(
        outcome,
    ))
}

fn respond(status: StatusCode, value: Value) -> (StatusCode, Vec<u8>) {
    (status, encode(&value).into_bytes())
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues = Vec::new();
    let names = match root.get("name") {
        None => {
            issues.push((
                "name".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
        }
        Some(value) => string_array(value, "name", &mut issues, None),
    };
    let group_by = match root.get("groupBy") {
        Some(Value::Array(items)) => {
            if items.is_empty() {
                issues.push(("groupBy".to_owned(), GROUP_BY_MIN_ISSUE.to_owned()));
            }
            items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| match item {
                    Value::String(key) => Some(key.clone()),
                    other => {
                        issues.push((format!("groupBy.{index}"), string_issue_message(other)));
                        None
                    }
                })
                .collect()
        }
        Some(other) => {
            issues.push((
                "groupBy".to_owned(),
                format!(
                    "Invalid input: expected array, received {}",
                    json_type_name(other)
                ),
            ));
            Vec::new()
        }
        None => {
            issues.push((
                "groupBy".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
        }
    };
    let aggregation = match root.get("aggregation") {
        None => {
            issues.push(("aggregation".to_owned(), enum_issue(&AGGREGATIONS)));
            "sum"
        }
        Some(Value::String(name)) => match static_member(&AGGREGATIONS, name) {
            Some(member) => member,
            None => {
                issues.push(("aggregation".to_owned(), enum_issue(&AGGREGATIONS)));
                "sum"
            }
        },
        Some(_) => {
            issues.push(("aggregation".to_owned(), enum_issue(&AGGREGATIONS)));
            "sum"
        }
    };
    let distinct_column = optional_enum(root, "distinctColumn", &DISTINCT_COLUMNS, &mut issues);
    let filters = match root.get("filters") {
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
        None => None,
    };
    let limit = match root.get("limit") {
        None => None,
        Some(Value::Number(number)) => {
            let value = number.as_f64().unwrap_or(f64::NAN);
            if !(value.is_finite() && value.fract() == 0.0) {
                issues.push((
                    "limit".to_owned(),
                    "Invalid input: expected int, received number".to_owned(),
                ));
                None
            } else if value <= 0.0 {
                issues.push((
                    "limit".to_owned(),
                    "Too small: expected number to be >0".to_owned(),
                ));
                None
            } else if value > 1000.0 {
                issues.push((
                    "limit".to_owned(),
                    "Too big: expected number to be <=1000".to_owned(),
                ));
                None
            } else {
                Some(value as i64)
            }
        }
        Some(other) => {
            issues.push((
                "limit".to_owned(),
                format!(
                    "Invalid input: expected number, received {}",
                    json_type_name(other)
                ),
            ));
            None
        }
    };
    let order_direction =
        optional_enum(root, "orderDirection", &["ASC", "DESC"], &mut issues).unwrap_or("DESC");
    if aggregation == "count_distinct"
        && distinct_column.is_none()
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
        return Err((
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": issues.into_iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>(),
            }),
        ));
    }
    Ok(Validated {
        names,
        group_by,
        aggregation,
        distinct_column,
        filters,
        limit,
        order_direction,
    })
}

async fn breakdown(
    pool: &PgPool,
    scope: &ObservabilityScope,
    request: &Request,
    validated: &Validated,
    process_time_zone: Option<&str>,
) -> Result<(StatusCode, Vec<u8>), AggregateError> {
    let rows = fetch(pool, scope, request, validated).await?;
    if let Some(row) = rows.first()
        && row
            .try_get::<bool, _>("overflow")
            .map_err(|error| Signal::Metric.db_error(error))?
    {
        return Ok(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": LIMIT_MESSAGE}),
        ));
    }
    let zone = js_date_zone(process_time_zone);
    let mut body = String::from("{\"groups\":[");
    for (row_index, row) in rows.iter().enumerate() {
        if row_index > 0 {
            body.push(',');
        }
        let mut dimensions = serde_json::Map::new();
        for (dimension_index, key) in validated.group_by.iter().enumerate() {
            let value = dimension_value(row, key, dimension_index, zone)?;
            dimensions.insert(key.clone(), value);
        }
        let value = row
            .try_get::<Option<f64>, _>("value")
            .map_err(|error| Signal::Metric.db_error(error))?
            .unwrap_or(0.0);
        let estimated_cost = row
            .try_get::<Option<f64>, _>("agg_estimatedCost")
            .map_err(|error| Signal::Metric.db_error(error))?;
        let cost_unit = row
            .try_get::<Option<String>, _>("agg_costUnit")
            .map_err(|error| Signal::Metric.db_error(error))?
            .filter(|unit| !unit.is_empty());
        body.push_str("{\"dimensions\":");
        write_js_value(&Value::Object(dimensions), &mut body);
        body.push_str(",\"value\":");
        write_js_value(&json!(value), &mut body);
        body.push_str(",\"estimatedCost\":");
        write_js_value(
            &super::observability_numeric_aggregate::finite_or_null(estimated_cost),
            &mut body,
        );
        body.push_str(",\"costUnit\":");
        match cost_unit {
            Some(unit) => write_js_value(&json!(unit), &mut body),
            None => body.push_str("null"),
        }
        body.push('}');
        if body.len() > RESPONSE_BUDGET {
            return Ok(respond(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": LIMIT_MESSAGE}),
            ));
        }
    }
    body.push_str("]}");
    Ok((StatusCode::OK, body.into_bytes()))
}

fn dimension_value(
    row: &sqlx::postgres::PgRow,
    key: &str,
    index: usize,
    zone: scarlett_runtime::observation::observe::observer_datetime::ObserverZone,
) -> Result<Value, AggregateError> {
    let alias = format!("group_by_{index}");
    match key {
        "timestamp" => {
            let text = row
                .try_get::<Option<&str>, _>(alias.as_str())
                .map_err(|error| Signal::Metric.db_error(error))?;
            let rendered = match text {
                Some(text) => date::render_group(&parse_timestamp_text(text), zone).map_err(|error| {
                    AggregateError::PinnedStorage(match error {
                        ObserverDateError::Domain(_) => {
                            "Metric breakdown date is outside the supported range".to_owned()
                        }
                        ObserverDateError::Zone(_) => {
                            "Metric breakdown date label is not available in the process time zone".to_owned()
                        }
                    })
                })?,
                None => None,
            };
            Ok(match rendered {
                Some(rendered) => json!(rendered),
                None => Value::Null,
            })
        }
        "value" => {
            let number = row
                .try_get::<Option<f64>, _>(alias.as_str())
                .map_err(|error| Signal::Metric.db_error(error))?;
            Ok(match number {
                Some(number) => json!(js_number_string(number)),
                None => Value::Null,
            })
        }
        "estimatedCost" => {
            let number = row
                .try_get::<Option<f64>, _>(alias.as_str())
                .map_err(|error| Signal::Metric.db_error(error))?;
            Ok(match number {
                Some(number) => json!(js_number_string(number)),
                None => Value::Null,
            })
        }
        _ => {
            let text = row
                .try_get::<Option<String>, _>(alias.as_str())
                .map_err(|error| Signal::Metric.db_error(error))?
                .filter(|text| !text.is_empty());
            Ok(match text {
                Some(text) => json!(text),
                None => Value::Null,
            })
        }
    }
}

async fn fetch(
    pool: &PgPool,
    scope: &ObservabilityScope,
    request: &Request,
    validated: &Validated,
) -> Result<Vec<sqlx::postgres::PgRow>, AggregateError> {
    let mut binds = Vec::new();
    let mut conditions = conditions_for(Signal::Metric, scope, request, None, &mut binds)?;
    let labels_expression = normalized_labels_expression();
    let mut selection = Vec::new();
    let mut grouping = Vec::new();
    let mut ordering = vec![format!(
        "\"value\" {} NULLS LAST",
        validated.order_direction
    )];
    let mut projections = vec![
        "overflow".to_owned(),
        "\"value\"".to_owned(),
        "\"agg_estimatedCost\"".to_owned(),
        "CASE WHEN NOT overflow THEN \"agg_costUnit\" END AS \"agg_costUnit\"".to_owned(),
    ];
    let mut lengths = vec!["COALESCE(octet_length(\"agg_costUnit\"), 0)::bigint".to_owned()];
    for (index, key) in validated.group_by.iter().enumerate() {
        let typed = METRIC_TYPED_COLUMNS.contains(&key.as_str());
        let alias = format!("group_by_{index}");
        ordering.push(format!("{alias} ASC NULLS LAST"));
        projections.push(format!(
            "CASE WHEN NOT overflow THEN {alias} END AS {alias}"
        ));
        if !matches!(key.as_str(), "value" | "estimatedCost") {
            lengths.push(format!("COALESCE(octet_length({alias}), 0)::bigint"));
        }
        let expression = if typed {
            match key.as_str() {
                "metricId" => "\"id\"".to_owned(),
                "executionSource" => EXECUTION_SOURCE_PROJECTION.to_owned(),
                "timestamp" => "\"timestamp\"::text".to_owned(),
                "value" => gated_measure("value"),
                "estimatedCost" => gated_measure("estimatedCost"),
                _ => format!("payload->>'{key}'"),
            }
        } else {
            binds.push(Bind::Text(key.clone()));
            let param = format!("${}", binds.len());
            format!("{labels_expression} ->> {param}")
        };
        selection.push(format!("{expression} AS \"{alias}\""));
        grouping.push(if key == "timestamp" {
            "\"timestamp\"".to_owned()
        } else {
            expression
        });
        if !typed {
            let param = format!("${}", binds.len());
            conditions.push(format!("{labels_expression} ->> {param} IS NOT NULL"));
            conditions.push(format!("{labels_expression} ->> {param} <> ''"));
        }
    }
    let value = value_expression(Signal::Metric, request)?;
    let limit = validated.limit.unwrap_or((MAX_GROUPS + 1) as i64);
    let ordering = ordering.join(", ");
    let sql = format!(
        "WITH grouped AS MATERIALIZED (\
            SELECT {}, {value} AS \"value\", {COST_SUM_EXPRESSION} AS \"agg_estimatedCost\", {COST_UNIT_EXPRESSION} AS \"agg_costUnit\" \
            FROM {TABLE} WHERE {} \
            GROUP BY {} ORDER BY {ordering} LIMIT {limit}\
         ), bounded AS (\
            SELECT *, COUNT(*) OVER () > {MAX_GROUPS} OR SUM({}) OVER () > {TRANSFER_BUDGET} AS overflow FROM grouped\
         ) SELECT {} FROM bounded ORDER BY {ordering}",
        selection.join(", "),
        conditions.join(" AND "),
        grouping.join(", "),
        lengths.join(" + "),
        projections.join(", "),
    );
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| Signal::Metric.db_error(error))?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(|error| Signal::Metric.db_error(error))?;
    let result = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(|error| Signal::Metric.db_error(error))?;
        if validated.group_by.iter().any(|key| key == "timestamp") {
            sqlx::query("SET LOCAL DateStyle TO 'ISO'")
                .execute(&mut *transaction)
                .await
                .map_err(|error| Signal::Metric.db_error(error))?;
        }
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
        query
            .fetch_all(&mut *transaction)
            .await
            .map_err(|error| Signal::Metric.db_error(error))
    }
    .await;
    let finalized = transaction
        .rollback()
        .await
        .map_err(|error| Signal::Metric.db_error(error));
    match result {
        Ok(rows) => {
            finalized?;
            connection.return_to_pool().await;
            Ok(rows)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Metric breakdown transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

pub(super) fn gated_measure(column: &'static str) -> String {
    format!(
        "CASE WHEN jsonb_typeof(payload->'{column}')='number' THEN (payload->>'{column}')::double precision END"
    )
}
