use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use futures_util::TryStreamExt;
use scarlett_core::contracts::js_json::write_js_value;
use scarlett_core::decisions::js_date::to_iso_string;
use scarlett_runtime::observation::observe::observer_datetime::{
    ObserverDateError, format_js_date_string_in_zone, js_date_zone,
};
use serde_json::{Value, json};
use sqlx::{Row, postgres::PgPool};

use super::factory_hono_query::project;
use super::factory_js_text::{js_number_string, json_type};
use super::observability_analytics::{
    AGGREGATION_ISSUE, AGGREGATIONS, GROUP_BY_TOO_SMALL, INTERVAL_ISSUE, INTERVALS,
    MAX_DIMENSION_CHARS, MAX_RESPONSE_BYTES, MAX_TIMESERIES_POINTS as MAX_TOTAL_POINTS,
    MAX_TRANSFER_BYTES, classify_timeseries_error, encode, interval_seconds, json_type_name,
    millisecond_bucket_expression, root_issue,
};
use super::observability_metric_breakdown::gated_measure;
use super::observability_numeric_aggregate::{
    AggregateError, Bind, COST_SUM_EXPRESSION, COST_UNIT_EXPRESSION, MetricFilters, Request,
    Signal, finite_or_null,
};
use super::observability_numeric_aggregate_query::{
    EXECUTION_SOURCE_PROJECTION, conditions_for, normalized_labels_expression, value_expression,
};
use super::observability_scope::ObservabilityScope;

const DISTINCT_COLUMNS: [&str; 14] = super::observability_analytics::DISTINCT_COLUMNS;
const TYPED_METRIC_KEYS: [&str; 33] = super::observability_analytics::TYPED_METRIC_COLUMNS;

const DISTINCT_COLUMN_ISSUE: &str = super::observability_analytics::DISTINCT_COLUMN_ISSUE;
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const STORAGE_UNAVAILABLE: &str = "Metric time series storage unavailable";
const BUSY_MESSAGE: &str = "Metric time series is busy";
const GROUP_BY_BUDGET: &str = "Metric time series groupBy dimension budget exceeded";
const RESPONSE_BUDGET: &str = "Metric time series result exceeds the response budget";
const DIMENSION_BUDGET: &str = "Metric time series dimension exceeds the maximum length";
/// Sentinel emitted by the series cost-unit expression when a bucket groups
/// rows with more than one distinct `costUnit`; surfaces as a null series
/// `costUnit` instead of silently adopting one bucket's unit.
const TRANSFER_BUDGET: &str = "Metric time series result exceeds the database transfer budget";
const POINT_BUDGET: &str = "Metric time series result exceeds the point limit";
const DATE_DOMAIN: &str = "Metric time series date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str =
    "Metric time series date label is not available in the process time zone";

static LIMITS: super::observability_analytics::TimeSeriesLimits =
    super::observability_analytics::TimeSeriesLimits {
        admission: &super::observability_analytics::OBSERVABILITY_ADMISSION,
        busy: BUSY_MESSAGE,
        dimensions: GROUP_BY_BUDGET,
        response: RESPONSE_BUDGET,
        unavailable: STORAGE_UNAVAILABLE,
    };

#[derive(Clone, Copy, PartialEq, Eq)]
enum DimKind {
    Timestamp,
    Numeric,
    Text,
    Label,
}

#[derive(Clone)]
struct ResolvedDim {
    key: String,
    kind: DimKind,
    expression: String,
}

struct Validated {
    names: Vec<String>,
    interval_key: &'static str,
    aggregation: &'static str,
    distinct_column: Option<&'static str>,
    filters: Option<MetricFilters>,
    group_by: Vec<String>,
    group_by_string: bool,
}

struct SeriesAccumulator {
    name: Value,
    points: Vec<Value>,
    cost_units: HashSet<String>,
    mixed: bool,
}

pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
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
    LIMITS
        .execute(
            pool,
            scope,
            validated.group_by_string,
            || resolve_group_by(&validated.group_by),
            async |transaction, scope, resolved| {
                fetch(transaction, scope, &validated, resolved, process_time_zone).await
            },
        )
        .await
}

fn apply_query_fallbacks(validated: &mut Validated, query: Option<&str>) {
    let projection = project(query, &["groupBy"]);
    if validated.group_by.is_empty()
        && let Some(values) = projection.get("groupBy")
    {
        match values.as_slice() {
            [single] if single.is_empty() => {}
            [_] => validated.group_by_string = true,
            _ => validated.group_by = values.clone(),
        }
    }
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let names = match root.get("name") {
        None => {
            issues.push((
                "name".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
        }
        Some(value) => {
            super::observability_numeric_aggregate::string_array(value, "name", &mut issues, None)
        }
    };
    let interval_key = match root.get("interval").and_then(Value::as_str) {
        Some(interval) => match INTERVALS.iter().copied().find(|member| *member == interval) {
            Some(member) => member,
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
    let aggregation = match root.get("aggregation").and_then(Value::as_str) {
        Some(aggregation) => match AGGREGATIONS
            .iter()
            .copied()
            .find(|member| *member == aggregation)
        {
            Some(member) => member,
            None => {
                issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
                "sum"
            }
        },
        None => {
            issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
            "sum"
        }
    };
    let distinct_column = match root.get("distinctColumn") {
        None => None,
        Some(value) => match value.as_str().and_then(|name| {
            DISTINCT_COLUMNS
                .iter()
                .copied()
                .find(|member| *member == name)
        }) {
            Some(column) => Some(column),
            None => {
                issues.push((
                    "distinctColumn".to_owned(),
                    DISTINCT_COLUMN_ISSUE.to_owned(),
                ));
                None
            }
        },
    };
    let filters = match root.get("filters") {
        Some(Value::Object(filters)) => Some(
            super::observability_numeric_aggregate::validate_metric_filters(filters, &mut issues),
        ),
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
    if aggregation == "count_distinct"
        && distinct_column.is_none()
        && issues.iter().all(|(field, message)| {
            matches!(
                field.as_str(),
                "name" | "filters.traceIds" | "filters.experimentIds" | "filters.name" | "groupBy"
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
            json!({"error": "Invalid request body", "issues": issues.into_iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>()}),
        ));
    }
    Ok(Validated {
        names,
        interval_key,
        aggregation,
        distinct_column,
        filters,
        group_by,
        group_by_string: false,
    })
}

fn resolve_group_by(keys: &[String]) -> Result<Vec<ResolvedDim>, AggregateError> {
    let mut resolved: Vec<ResolvedDim> = Vec::with_capacity(keys.len());
    for key in keys {
        let typed = TYPED_METRIC_KEYS.contains(&key.as_str());
        let (kind, expression) = if typed {
            match key.as_str() {
                "metricId" => (DimKind::Text, "id".to_owned()),
                "timestamp" => (
                    DimKind::Timestamp,
                    "date_trunc('milliseconds', timestamp)".to_owned(),
                ),
                "value" => (DimKind::Numeric, gated_measure("value")),
                "estimatedCost" => (DimKind::Numeric, gated_measure("estimatedCost")),
                "executionSource" => (DimKind::Text, EXECUTION_SOURCE_PROJECTION.to_owned()),
                _ => (DimKind::Text, format!("payload->>'{key}'")),
            }
        } else {
            (DimKind::Label, String::new())
        };
        resolved.push(ResolvedDim {
            key: key.clone(),
            kind,
            expression,
        });
    }
    Ok(resolved)
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    scope: &ObservabilityScope,
    validated: &Validated,
    resolved: &[ResolvedDim],
    process_time_zone: Option<&str>,
) -> Result<(StatusCode, Value), AggregateError> {
    let seconds = interval_seconds(validated.interval_key);
    let bucket_expression = millisecond_bucket_expression(seconds);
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
    let aggregate_expression = value_expression(Signal::Metric, &request)?;
    let mut binds: Vec<Bind> = Vec::new();
    let mut conditions = conditions_for(Signal::Metric, scope, &request, None, &mut binds)?;
    let labels = normalized_labels_expression();
    let mut resolved: Vec<ResolvedDim> = resolved.to_vec();
    for dim in resolved.iter_mut() {
        if dim.kind == DimKind::Label {
            binds.push(Bind::Text(dim.key.clone()));
            let index = binds.len();
            let expression = format!("{labels} ->> ${index}");
            conditions.push(format!("{expression} IS NOT NULL"));
            dim.expression = expression;
        }
    }
    let select_sql = grouped_query(
        &bucket_expression,
        &aggregate_expression,
        &conditions,
        &resolved,
    );
    let mut query = sqlx::query(&select_sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::TextArray(values) => query.bind(values),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
            Bind::PercentileArray(value) => query.bind(value),
        };
    }
    let timestamp_zone = resolved
        .iter()
        .any(|dim| dim.kind == DimKind::Timestamp)
        .then(|| js_date_zone(process_time_zone));
    let mut stream = query.fetch(&mut *transaction);
    let mut points: Vec<Value> = Vec::new();
    let mut series_index: HashMap<String, usize> = HashMap::new();
    let mut series: Vec<SeriesAccumulator> = Vec::new();
    let mut overall_cost_units: HashSet<String> = HashSet::new();
    let mut overall_cost_mixed = false;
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
        let estimated_cost: Option<f64> = row.try_get("agg_estimatedcost").map_err(classify)?;
        let cost_unit: Option<String> = row.try_get("agg_costunit").map_err(classify)?;
        let point = json!({
            "timestamp": to_iso_string(bucket),
            "value": finite_or_null(Some(value.unwrap_or(0.0))),
            "estimatedCost": finite_or_null(estimated_cost),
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
            record_cost_unit(
                &mut overall_cost_units,
                &mut overall_cost_mixed,
                estimated_cost,
                cost_unit.as_deref(),
            );
            points.push(point);
            continue;
        }
        let mut name_parts: Vec<String> = Vec::with_capacity(resolved.len());
        let mut raw_tuple: Vec<Value> = Vec::with_capacity(resolved.len());
        for (index, dim) in resolved.iter().enumerate() {
            let alias = format!("group_by_{index}");
            match dim.kind {
                DimKind::Timestamp => {
                    let millis: i64 = row.try_get(alias.as_str()).map_err(classify)?;
                    let Some(zone) = timestamp_zone else {
                        return Err(AggregateError::PinnedStorage(
                            "Missing metric time series date zone".to_owned(),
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
                    name_parts.push(timestamp_series_label(label, millis));
                    raw_tuple.push(json!(millis));
                }
                DimKind::Numeric => {
                    let number: Option<f64> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(number.map_or_else(|| "\\N".to_owned(), js_number_string));
                    raw_tuple.push(finite_or_null(number));
                }
                DimKind::Text | DimKind::Label => {
                    let text: Option<String> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(
                        text.as_deref()
                            .map_or_else(|| "\\N".to_owned(), escape_series_label),
                    );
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
                series.push(SeriesAccumulator {
                    name,
                    points: Vec::new(),
                    cost_units: HashSet::new(),
                    mixed: false,
                });
                *entry.insert(index)
            }
        };
        let acc = &mut series[index];
        record_cost_unit(
            &mut acc.cost_units,
            &mut acc.mixed,
            estimated_cost,
            cost_unit.as_deref(),
        );
        acc.points.push(point);
    }
    let series = if resolved.is_empty() {
        let name = validated.names.join("|");
        let cost_unit = single_cost_unit(&overall_cost_units, overall_cost_mixed);
        vec![json!({
            "name": name,
            "costUnit": cost_unit,
            "points": points,
        })]
    } else {
        series
            .iter()
            .map(|acc| {
                json!({
                    "name": acc.name,
                    "costUnit": single_cost_unit(&acc.cost_units, acc.mixed),
                    "points": acc.points,
                })
            })
            .collect::<Vec<_>>()
    };
    Ok((StatusCode::OK, json!({"series": series})))
}

fn record_cost_unit(
    units: &mut HashSet<String>,
    mixed: &mut bool,
    amount: Option<f64>,
    unit: Option<&str>,
) {
    if amount.is_none() {
        return;
    }
    match unit.filter(|unit| !unit.trim().is_empty()) {
        Some(unit) => {
            units.insert(unit.to_owned());
        }
        None => *mixed = true,
    }
}

fn escape_series_label(label: &str) -> String {
    label.replace('\\', "\\\\").replace('|', "\\|")
}

fn timestamp_series_label(label: String, millis: i64) -> String {
    match millis.rem_euclid(1_000) {
        0 => label,
        fraction => format!("{label} [{fraction:03} ms]"),
    }
}

#[cfg(test)]
mod timestamp_series_label_tests {
    use super::timestamp_series_label;
    const LABEL: &str = "Tue Feb 10 2026 10:00:00 GMT+0000 (Coordinated Universal Time)";
    #[test]
    fn all_millisecond_offsets_have_unique_names() {
        let names: std::collections::HashSet<_> = (0..1000)
            .map(|ms| timestamp_series_label(LABEL.to_owned(), ms))
            .collect();
        assert_eq!(names.len(), 1000);
    }
    #[test]
    fn whole_seconds_unchanged() {
        assert_eq!(timestamp_series_label(LABEL.to_owned(), 0), LABEL);
        assert_eq!(timestamp_series_label(LABEL.to_owned(), -1000), LABEL);
    }
    #[test]
    fn exact_positive_and_negative_fraction() {
        assert_eq!(
            timestamp_series_label(LABEL.to_owned(), 1),
            format!("{LABEL} [001 ms]")
        );
        assert_eq!(
            timestamp_series_label(LABEL.to_owned(), -1),
            format!("{LABEL} [999 ms]")
        );
        assert_eq!(
            timestamp_series_label(LABEL.to_owned(), -999),
            format!("{LABEL} [001 ms]")
        );
    }
}

#[cfg(test)]
mod series_label_tests {
    use super::escape_series_label;

    #[test]
    fn escapes_reserved_label_characters() {
        assert_eq!(escape_series_label("gold"), "gold");
        assert_eq!(escape_series_label(""), "");
        assert_eq!(escape_series_label("east|blue"), r"east\|blue");
        assert_eq!(escape_series_label(r"\N"), r"\\N");
    }
}

fn single_cost_unit(units: &HashSet<String>, mixed: bool) -> Value {
    if mixed || units.len() != 1 {
        return Value::Null;
    }
    units.iter().next().map_or(Value::Null, |unit| json!(unit))
}

fn grouped_query(
    bucket: &str,
    aggregate: &str,
    conditions: &[String],
    dimensions: &[ResolvedDim],
) -> String {
    use super::observability_analytics::{DimensionKind, GroupedDimension};

    let dimensions = dimensions.iter().map(|dimension| GroupedDimension {
        expression: &dimension.expression,
        kind: match dimension.kind {
            DimKind::Timestamp => DimensionKind::Timestamp,
            DimKind::Numeric => DimensionKind::Numeric,
            DimKind::Text | DimKind::Label => DimensionKind::Text,
        },
    });
    let extra_select = [
        format!("{COST_SUM_EXPRESSION} AS agg_estimatedcost"),
        format!("{COST_UNIT_EXPRESSION} AS agg_costunit"),
    ];
    let extra_projection = [
        "agg_estimatedcost".to_owned(),
        "CASE WHEN NOT (dimension_overflow OR point_overflow OR transfer_overflow) THEN agg_costunit END AS agg_costunit".to_owned(),
    ];
    let extra_lengths = ["COALESCE(octet_length(agg_costunit), 0)::bigint".to_owned()];
    let extra_oversized = [format!(
        "COALESCE(length(agg_costunit) > {MAX_DIMENSION_CHARS}, false)"
    )];
    super::observability_analytics::grouped_query(
        "scarlett_observability_events",
        bucket,
        aggregate,
        conditions,
        dimensions,
        &extra_select,
        &extra_projection,
        &extra_lengths,
        &extra_oversized,
        MAX_DIMENSION_CHARS,
        MAX_TOTAL_POINTS,
        MAX_TRANSFER_BYTES,
    )
}

fn classify(source: sqlx::Error) -> AggregateError {
    classify_timeseries_error(source, STORAGE_UNAVAILABLE)
}
