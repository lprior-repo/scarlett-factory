//! Query execution half of the numeric aggregate: condition building, the
//! landed close-on-drop transaction pattern, and response assembly. See
//! factory-observability-numeric-aggregate.rs for the pinned contract.

use super::observability_numeric_aggregate::{
    BASELINE_CONDITION, Bind, COST_SUM_EXPRESSION, COST_UNIT_EXPRESSION, CommonFilters,
    MEASURE_GATE_FEEDBACK, MEASURE_GATE_VALUE, Request, Signal, TABLE, change_percent,
    finite_or_null, shift, time_bound,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

pub(super) fn push_eq(binds: &mut Vec<Bind>, conditions: &mut Vec<String>, key: &str, value: &str) {
    binds.push(Bind::Text(value.to_owned()));
    let column = match key {
        "executionSource" => "COALESCE(payload->>'executionSource', payload->>'source')".to_owned(),
        "feedbackSource" => {
            "COALESCE(payload->>'feedbackSource', payload->>'source', '')".to_owned()
        }
        "reviewStatus" => "COALESCE(payload->>'reviewStatus', 'needs-review')".to_owned(),
        _ => format!("payload->>'{key}'"),
    };
    conditions.push(format!("{column} = ${}::text", binds.len()));
}

/// Apply coerced date bounds (including epoch zero) and intersect common filters.
fn push_common(
    binds: &mut Vec<Bind>,
    conditions: &mut Vec<String>,
    common: &CommonFilters,
    window: Option<(i64, i64)>,
) -> Result<(), String> {
    // A comparison window overrides the body bounds; otherwise the pinned
    // applyCommonFilters coerced values are real bounds and only absent
    // Options skip the condition.
    let start_bound = window.map(|(start, _)| start).or(common.start_ms);
    let end_bound = window.map(|(_, end)| end).or(common.end_ms);
    if let Some(start_ms) = start_bound {
        if common.start_exclusive {
            conditions.push(time_bound(binds, ">", start_ms)?);
        } else {
            conditions.push(time_bound(binds, ">=", start_ms)?);
        }
    }
    if let Some(end_ms) = end_bound {
        if common.end_exclusive {
            conditions.push(time_bound(binds, "<", end_ms)?);
        } else {
            conditions.push(time_bound(binds, "<=", end_ms)?);
        }
    }
    for (key, value) in &common.eq {
        push_eq(binds, conditions, key, value);
    }
    if !common.tags.is_empty() {
        // Landed score parity: jsonb containment against the jsonb tag array.
        binds.push(Bind::Json(json!(common.tags)));
        conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
    }
    Ok(())
}

fn push_in_column(
    binds: &mut Vec<Bind>,
    conditions: &mut Vec<String>,
    column: &str,
    values: &[String],
) {
    if values.is_empty() {
        return;
    }
    binds.push(Bind::TextArray(values.to_vec()));
    conditions.push(format!(
        "payload->>'{column}' = ANY(${}::text[])",
        binds.len()
    ));
}

pub(super) fn conditions_for(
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
            push_in_column(binds, &mut conditions, "name", &request.names);
            if let Some(filters) = &request.metric_filters {
                push_common(binds, &mut conditions, &filters.common, window)?;
                push_in_column(binds, &mut conditions, "traceId", &filters.trace_ids);
                push_in_column(
                    binds,
                    &mut conditions,
                    "experimentId",
                    &filters.experiment_ids,
                );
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
                    conditions.push(format!("(CASE WHEN jsonb_typeof(payload->'labels') = 'object' THEN payload->'labels' ELSE '{{}}'::jsonb END) @> ${}::jsonb", binds.len()));
                }
            }
        }
        Signal::Feedback => {
            push_eq(
                binds,
                &mut conditions,
                "feedbackType",
                &request.feedback_type,
            );
            if let Some(source) = &request.feedback_source {
                // Pinned pushFeedbackIdentity scalar equality; node-pg binds a
                // repeated-key query array as one quoted PostgreSQL array literal.
                push_eq(binds, &mut conditions, "feedbackSource", source);
            }
            conditions.push(MEASURE_GATE_FEEDBACK.to_owned());
            if let Some(filters) = &request.feedback_filters {
                push_common(binds, &mut conditions, &filters.common, window)?;
                match &filters.feedback_type {
                    Some(super::observability_numeric_aggregate::FeedbackTypeFilter::Single(
                        value,
                    )) => {
                        push_eq(binds, &mut conditions, "feedbackType", value);
                    }
                    Some(super::observability_numeric_aggregate::FeedbackTypeFilter::Multiple(
                        ids,
                    )) if !ids.is_empty() => {
                        binds.push(Bind::TextArray(ids.clone()));
                        conditions.push(format!(
                            "payload->>'feedbackType' = ANY(${}::text[])",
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
                    push_eq(binds, &mut conditions, "feedbackSource", source);
                }
                if let Some(user_id) = filters
                    .feedback_user_id
                    .as_deref()
                    .filter(|value| !value.is_empty())
                {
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

fn value_expression(signal: Signal, request: &Request) -> Result<String, String> {
    let measure =
        format!("CASE WHEN {MEASURE_GATE_VALUE} THEN (payload->>'value')::double precision END");
    Ok(match request.aggregation {
        "avg" => format!("AVG({measure})"),
        "min" => format!("MIN({measure})"),
        "max" => format!("MAX({measure})"),
        "count" => format!("COUNT({measure})::double precision"),
        "last" => format!(
            "(array_agg({measure} ORDER BY timestamp DESC) FILTER (WHERE {MEASURE_GATE_VALUE}))[1]"
        ),
        "count_distinct" if matches!(signal, Signal::Metric) => {
            let column = request
                .distinct_column
                .ok_or_else(|| "Missing validated metric dimension".to_owned())?;
            format!("COUNT(DISTINCT payload->>'{column}')::double precision")
        }
        _ => format!("SUM({measure})"),
    })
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
        format!(" WHERE {}", conditions.join(" AND "))
    };
    let mut fields = vec![format!("'value', {}", value_expression(signal, request)?)];
    if matches!(signal, Signal::Metric) {
        fields.push(format!("'estimated_cost', {COST_SUM_EXPRESSION}"));
        fields.push(format!("'cost_unit', {COST_UNIT_EXPRESSION}"));
    }
    Ok(format!(
        "(SELECT jsonb_build_object({}) FROM {TABLE}{where_clause})",
        fields.join(", ")
    ))
}

pub(super) async fn handle(
    pool: &PgPool,
    signal: Signal,
    body: Option<Value>,
    raw_query: Option<&str>,
    local: bool,
) -> Result<(StatusCode, Value), String> {
    let request = match super::observability_numeric_aggregate::validate(signal, body, raw_query) {
        Ok(request) => request,
        Err(response) => return Ok(response),
    };
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": super::observability_numeric_aggregate::DOMAIN_UNAVAILABLE}),
        ));
    }
    let admission = match signal {
        Signal::Metric => &super::observability_numeric_aggregate::METRIC_ADMISSION,
        Signal::Feedback => &super::observability_numeric_aggregate::FEEDBACK_ADMISSION,
    };
    let Ok(_permit) = admission.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": signal.busy()}),
        ));
    };
    tokio::time::timeout(
        super::observability_numeric_aggregate::QUERY_DEADLINE,
        aggregate(pool, signal, &request),
    )
    .await
    .map_err(|_| signal.deadline())?
}

async fn aggregate(
    pool: &PgPool,
    signal: Signal,
    request: &Request,
) -> Result<(StatusCode, Value), String> {
    let mut connection = pool
        .acquire()
        .await
        .map_err(|error| signal.db_error(error))?;
    // Mark before BEGIN: when the request deadline drops the begin future after
    // PostgreSQL accepted BEGIN but before SQLx observed ReadyForQuery, the
    // transaction depth stays 0 and the rollback guard queues nothing. The mark
    // guarantees the socket is closed instead of rejoining the pool with an open
    // transaction (sqlx-postgres 0.8.6 transaction.rs begin).
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(|error| signal.db_error(error))?;
    let result = async {
        sqlx::query(super::observability_numeric_aggregate::STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(|error| signal.db_error(error))?;
        fetch(&mut transaction, signal, request).await
    }
    .await;
    let finalized = transaction
        .rollback()
        .await
        .map_err(|error| signal.db_error(error));
    match result {
        Ok(response) => {
            finalized?;
            // Confirmed rollback and depth back to zero: hand the socket to the
            // pool explicitly (ping + release). return_to_pool takes the live
            // connection out, so the close-on-drop mark is bypassed and the
            // PoolConnection drop only runs pool maintenance.
            connection.return_to_pool().await;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "{} aggregate transaction did not close cleanly", signal.kind());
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
    let previous_window = request
        .compare_period
        .as_ref()
        .filter(|period| period.truthy())
        .and_then(|period| {
            let common = match signal {
                Signal::Metric => request
                    .metric_filters
                    .as_ref()
                    .map(|filters| &filters.common),
                Signal::Feedback => request
                    .feedback_filters
                    .as_ref()
                    .map(|filters| &filters.common),
            }?;
            let start_ms = common.start_ms?;
            let end_ms = common.end_ms?;
            Some(shift(start_ms, end_ms, period.named()))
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
            Bind::Json(value) => query.bind(value),
        };
    }
    let row = query
        .fetch_one(transaction)
        .await
        .map_err(|error| signal.db_error(error))?;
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
                let prev: Option<Value> = row
                    .try_get("prev")
                    .map_err(|error| signal.db_error(error))?;
                let prev = prev.unwrap_or_else(|| json!({}));
                let previous_value = prev.get("value").and_then(Value::as_f64);
                let previous_estimated_cost = prev.get("estimated_cost").and_then(Value::as_f64);
                payload["previousValue"] = finite_or_null(previous_value);
                payload["previousEstimatedCost"] = finite_or_null(previous_estimated_cost);
                payload["changePercent"] = change_percent(value, previous_value);
                payload["costChangePercent"] =
                    change_percent(estimated_cost, previous_estimated_cost);
            }
            payload
        }
        Signal::Feedback => {
            let mut payload = json!({"value": finite_or_null(value)});
            if comparing {
                let prev: Option<Value> = row
                    .try_get("prev")
                    .map_err(|error| signal.db_error(error))?;
                let previous_value = prev
                    .unwrap_or_else(|| json!({}))
                    .get("value")
                    .and_then(Value::as_f64);
                payload["previousValue"] = finite_or_null(previous_value);
                payload["changePercent"] = change_percent(value, previous_value);
            }
            payload
        }
    };
    Ok((StatusCode::OK, payload))
}
