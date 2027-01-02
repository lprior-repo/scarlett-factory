//! Query execution half of the numeric aggregate: condition building, the
//! landed close-on-drop transaction pattern, and response assembly. See
//! observability/observability-numeric-aggregate.rs for the pinned contract.

use super::observability_numeric_aggregate::{
    AggregateError, Bind, COST_SUM_EXPRESSION, COST_UNIT_EXPRESSION, CommonFilters,
    MEASURE_GATE_FEEDBACK, MEASURE_GATE_VALUE, Request, Signal, TABLE, TimeBound, change_percent,
    finite_or_null, shift, time_bound,
};
use super::observability_scope::ObservabilityScope;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

/// The pinned writer promotes `source` to `executionSource` at write time;
/// equality and count_distinct must project through the same expression so a
/// older row carrying only `source` counts under the same predicate that
/// filters it.
pub(super) const EXECUTION_SOURCE_PROJECTION: &str =
    "COALESCE(payload->>'executionSource', payload->>'source')";

/// Exact ECMAScript `String.prototype.trim` character set (WhiteSpace union
/// LineTerminator), mirroring factory_js_text::is_whitespace. U+0085 is
/// deliberately absent: it is category Cc, not Space_Separator, and the
/// pinned trim leaves it intact.
const JS_TRIM_CHARS: &str = "\t\n\u{b}\u{c}\r \u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

pub(super) fn push_eq(binds: &mut Vec<Bind>, conditions: &mut Vec<String>, key: &str, value: &str) {
    binds.push(Bind::Text(value.to_owned()));
    let column = match key {
        "executionSource" => EXECUTION_SOURCE_PROJECTION.to_owned(),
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
) -> Result<(), AggregateError> {
    // A comparison window overrides the body bounds; otherwise the pinned
    // applyCommonFilters coerced values are real bounds and only absent
    // Options skip the condition.
    let start_bound = window.map(|(start, _)| start).or(common.start_ms);
    let end_bound = window.map(|(_, end)| end).or(common.end_ms);
    if let Some(start_ms) = start_bound {
        let bound = if common.start_exclusive {
            TimeBound::ExclusiveStart
        } else {
            TimeBound::InclusiveStart
        };
        conditions.push(time_bound(binds, bound, start_ms)?);
    }
    if let Some(end_ms) = end_bound {
        let bound = if common.end_exclusive {
            TimeBound::ExclusiveEnd
        } else {
            TimeBound::InclusiveEnd
        };
        conditions.push(time_bound(binds, bound, end_ms)?);
    }
    for (key, value) in &common.eq {
        push_eq(binds, conditions, key, value);
    }
    if !common.tags.is_empty() {
        // Landed score behavior: jsonb containment against the jsonb tag array.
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
    scope: &ObservabilityScope,
    request: &Request,
    window: Option<(i64, i64)>,
    binds: &mut Vec<Bind>,
) -> Result<Vec<String>, AggregateError> {
    let mut conditions = vec![
        format!("kind='{}'", signal.kind()),
        scope.event_predicate(""),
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
                    let bound_labels = repair_labels_for_pg(labels)?;
                    binds.push(Bind::Json(bound_labels));
                    conditions.push(format!(
                        "{} @> ${}::jsonb",
                        normalized_labels_expression(),
                        binds.len()
                    ));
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

/// Pinned normalizeLabels applied to the stored record: trim keys and values
/// with ECMAScript trim, drop non-string values and entries blank after trim,
/// and merge duplicate trimmed keys last-write-wins. The pinned merge order
/// is JS object insertion order, which jsonb does not preserve (it sorts keys
/// by length then bytes), so ties break deterministically on original key
/// bytes instead. Stored labels that are arrays mirror Object.entries index
/// keys; other shapes normalize to an empty object like the pinned writer.
pub(super) fn normalized_labels_expression() -> String {
    let ws = format!("'{JS_TRIM_CHARS}'");
    format!(
        "COALESCE((SELECT jsonb_object_agg(key, value) FROM (
            SELECT DISTINCT ON (key) key, value FROM (
                SELECT btrim(entry.key, {ws}) COLLATE \"C\" AS key,
                       btrim(entry.value #>> '{{}}', {ws}) AS value,
                       entry.key COLLATE \"C\" AS raw_key
                FROM jsonb_each(CASE WHEN jsonb_typeof(payload->'labels') = 'object'
                                     THEN payload->'labels' ELSE '{{}}'::jsonb END) AS entry
                WHERE jsonb_typeof(entry.value) = 'string'
                UNION ALL
                SELECT (entry.ordinality - 1)::text, btrim(entry.value #>> '{{}}', {ws}), ''
                FROM jsonb_array_elements(CASE WHEN jsonb_typeof(payload->'labels') = 'array'
                                               THEN payload->'labels' ELSE '[]'::jsonb END)
                     WITH ORDINALITY AS entry(value, ordinality)
                WHERE jsonb_typeof(entry.value) = 'string'
            ) trimmed WHERE key <> '' AND value <> '' ORDER BY key, raw_key DESC
        ) normalized), '{{}}'::jsonb)"
    )
}

/// Pinned toPgJson repair for the request-side label filter: strip NUL from
/// each string (PostgreSQL rejects NUL in text payloads) and fail with the
/// pinned collision message when two keys are equal after repair.
pub(super) fn repair_labels_for_pg(labels: &Value) -> Result<Value, AggregateError> {
    let Some(object) = labels.as_object() else {
        return Ok(labels.clone());
    };
    let mut repaired = serde_json::Map::with_capacity(object.len());
    for (key, value) in object {
        let repaired_key = strip_nul(key);
        if repaired.contains_key(&repaired_key) {
            return Err(AggregateError::LabelKeyCollision(repaired_key));
        }
        repaired.insert(repaired_key, repair_json_value(value));
    }
    Ok(Value::Object(repaired))
}

fn strip_nul(text: &str) -> String {
    text.replace('\0', "")
}

fn repair_json_value(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(strip_nul(text)),
        other => other.clone(),
    }
}

pub(super) fn value_expression(
    signal: Signal,
    request: &Request,
) -> Result<String, AggregateError> {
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
                .ok_or(AggregateError::MissingDimension)?;
            let expression = match column {
                "executionSource" => EXECUTION_SOURCE_PROJECTION.to_owned(),
                _ => format!("payload->>'{column}'"),
            };
            format!("COUNT(DISTINCT {expression})::double precision")
        }
        _ => format!("SUM({measure})"),
    })
}

fn window_select(
    signal: Signal,
    scope: &ObservabilityScope,
    request: &Request,
    window: Option<(i64, i64)>,
    binds: &mut Vec<Bind>,
) -> Result<String, AggregateError> {
    let conditions = conditions_for(signal, scope, request, window, binds)?;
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
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, AggregateError> {
    let request = match super::observability_numeric_aggregate::validate(signal, body, raw_query) {
        Ok(request) => request,
        Err(response) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                response,
            ));
        }
    };
    let Some(scope) = scope else {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": super::observability_numeric_aggregate::DOMAIN_UNAVAILABLE}),
        )));
    };
    let admission = match signal {
        Signal::Metric => &super::observability_numeric_aggregate::METRIC_ADMISSION,
        Signal::Feedback => &super::observability_numeric_aggregate::FEEDBACK_ADMISSION,
    };
    let Ok((_permit, deadline)) = super::observability_analytics::wait_for_admission(
        admission,
        super::observability_numeric_aggregate::QUERY_DEADLINE,
    )
    .await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": signal.busy()}),
        )));
    };
    tokio::time::timeout_at(deadline, aggregate(pool, signal, scope, &request))
        .await
        .map_err(|_| signal.deadline())?
        .map(super::observability_analytics::AdmissionReply::Complete)
}

async fn aggregate(
    pool: &PgPool,
    signal: Signal,
    scope: &ObservabilityScope,
    request: &Request,
) -> Result<(StatusCode, Value), AggregateError> {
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
        fetch(&mut transaction, signal, scope, request).await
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
    scope: &ObservabilityScope,
    request: &Request,
) -> Result<(StatusCode, Value), AggregateError> {
    let previous_window = request
        .compare_period
        .as_ref()
        .filter(|period| period.is_present())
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
    let current = window_select(signal, scope, request, None, &mut binds)?;
    let mut sql = format!("SELECT {current} AS cur");
    if let Some(window) = previous_window {
        let previous = window_select(signal, scope, request, Some(window), &mut binds)?;
        sql.push_str(&format!(", {previous} AS prev"));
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
                let previous_cost_unit = prev.get("cost_unit").and_then(Value::as_str);
                payload["costChangePercent"] = cost_change_percent(
                    estimated_cost,
                    previous_estimated_cost,
                    cost_unit,
                    previous_cost_unit,
                );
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

fn cost_change_percent(
    current: Option<f64>,
    previous: Option<f64>,
    current_unit: Option<&str>,
    previous_unit: Option<&str>,
) -> Value {
    if matches!((current_unit, previous_unit), (Some(current), Some(previous)) if !current.trim().is_empty() && current == previous)
    {
        change_percent(current, previous)
    } else {
        Value::Null
    }
}

#[cfg(test)]
mod cost_unit_tests {
    use super::cost_change_percent;
    use serde_json::{Value, json};

    #[test]
    fn only_matching_known_units_are_comparable() {
        let current = Some(2.0);
        let previous = Some(1.0);
        assert_eq!(
            cost_change_percent(current, previous, Some("USD"), Some("USD")),
            json!(100.0)
        );
        assert_eq!(
            cost_change_percent(current, previous, Some("EUR"), Some("EUR")),
            json!(100.0)
        );
        for (unit, previous_unit) in [
            (Some("USD"), Some("EUR")),
            (Some("USD"), None),
            (None, Some("USD")),
            (None, None),
            (Some(""), Some("")),
            (Some(" "), Some(" ")),
        ] {
            assert_eq!(
                cost_change_percent(current, previous, unit, previous_unit),
                Value::Null
            );
        }
        assert_eq!(
            cost_change_percent(current, Some(0.0), Some("USD"), Some("USD")),
            Value::Null
        );
        assert_eq!(
            cost_change_percent(None, previous, Some("USD"), Some("USD")),
            Value::Null
        );
        assert_eq!(
            cost_change_percent(Some(0.0), previous, Some("USD"), Some("USD")),
            json!(-100.0)
        );
    }
}
