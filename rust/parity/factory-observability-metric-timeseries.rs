//! Pinned `getMetricTimeSeries` port over the real `scarlett_observability_events`
//! metric rows. Mirrors the landed score timeseries transaction, budget and
//! bounded-window shape while reproducing the pinned metric aggregation, cost
//! summary, groupBy resolution and series naming. See
//! factory-observability-numeric-aggregate.rs for the shared metric contract.

use std::collections::{HashMap, HashSet};

use axum::http::StatusCode;
use factory_decisions::js_date::to_iso_string;
use futures_util::TryStreamExt;
use mastra_om::observe::observer_datetime::{ObserverDateError, format_js_date_string_in_zone, js_date_zone};
use mastra_contracts::js_json::write_js_value;
use serde_json::{Value, json};
use sqlx::{Connection, Row, postgres::PgPool};
use tokio::sync::Semaphore;
use tokio::time::Duration;

use super::factory_hono_query::project;
use super::factory_js_text::{js_number_string, json_type};
use super::observability_numeric_aggregate::{
    AggregateError, Bind, MetricFilters, Request, Signal, STATEMENT_TIMEOUT_SQL,
    COST_SUM_EXPRESSION, COST_UNIT_EXPRESSION, finite_or_null,
};
use super::observability_numeric_aggregate_query::{
    EXECUTION_SOURCE_PROJECTION, conditions_for,
};
use super::observability_score_filters::{json_type_name, root_issue};

const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];
const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];
const DISTINCT_COLUMNS: [&str; 14] = [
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
/// Pinned `METRIC_TYPED_COLUMNS`: metric-specific columns plus the common
/// context columns, minus bigserial/jsonb/text[]/xid8 storage columns.
const TYPED_METRIC_KEYS: [&str; 33] = [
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

const AGGREGATION_ISSUE: &str =
    "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const INTERVAL_ISSUE: &str =
    "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const DISTINCT_COLUMN_ISSUE: &str = "Invalid option: expected one of \"entityType\"|\"entityName\"|\"parentEntityType\"|\"parentEntityName\"|\"rootEntityType\"|\"rootEntityName\"|\"name\"|\"provider\"|\"model\"|\"environment\"|\"executionSource\"|\"serviceName\"|\"threadId\"|\"resourceId\"";
const DISTINCT_COLUMN_REFINE_ISSUE: &str =
    "distinctColumn is required when aggregation is 'count_distinct'";
const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";
const GROUP_BY_THROW: &str = "groupBy.map is not a function";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const STORAGE_UNAVAILABLE: &str = "Metric time series storage unavailable";
const BUSY_MESSAGE: &str = "Metric time series is busy";
const GROUP_BY_BUDGET: &str = "Metric time series groupBy dimension budget exceeded";
const RESPONSE_BUDGET: &str = "Metric time series result exceeds the response budget";
const DIMENSION_BUDGET: &str = "Metric time series dimension exceeds the maximum length";
const TRANSFER_BUDGET: &str = "Metric time series result exceeds the database transfer budget";
const POINT_BUDGET: &str = "Metric time series result exceeds the point limit";
const DATE_DOMAIN: &str = "Metric time series date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str =
    "Metric time series date label is not available in the process time zone";

const QUERY_DEADLINE: Duration = Duration::from_secs(5);
const MAX_TOTAL_POINTS: usize = 20_000;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRANSFER_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIMENSION_CHARS: usize = 4096;
const MAX_GROUP_BY_KEYS: usize = 16;
const TIME_CLIP_MS: i64 = 8_640_000_000_000_000;

static ADMISSION: Semaphore = Semaphore::const_new(2);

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
    /// Bind placeholder for a labels lookup key (`payload->'labels'->>$N`).
    label_bind: Option<usize>,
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
    let projection = project(query, &["groupBy"]);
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
    let names = match root.get("name") {
        None => {
            issues.push((
                "name".to_owned(),
                "Invalid input: expected array, received undefined".to_owned(),
            ));
            Vec::new()
        }
        Some(value) => super::observability_numeric_aggregate::string_array(value, "name", &mut issues, None),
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
        Some(aggregation) => match AGGREGATIONS.iter().copied().find(|member| *member == aggregation) {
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
        Some(value) => match value.as_str().and_then(|name| DISTINCT_COLUMNS.iter().copied().find(|member| *member == name)) {
            Some(column) => Some(column),
            None => {
                issues.push(("distinctColumn".to_owned(), DISTINCT_COLUMN_ISSUE.to_owned()));
                None
            }
        },
    };
    let filters = match root.get("filters") {
        Some(Value::Object(filters)) => Some(super::observability_numeric_aggregate::validate_metric_filters(
            filters,
            &mut issues,
        )),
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
        && issues
            .iter()
            .all(|(field, message)| {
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
                "timestamp" => (DimKind::Timestamp, "timestamp".to_owned()),
                "value" => (DimKind::Numeric, "(payload->>'value')::double precision".to_owned()),
                "estimatedCost" => (
                    DimKind::Numeric,
                    "(payload->>'estimatedCost')::double precision".to_owned(),
                ),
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
            label_bind: None,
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
    let measure = "(payload->>'value')::double precision";
    let aggregate_expression = match validated.aggregation {
        "count_distinct" => {
            let column = validated
                .distinct_column
                .ok_or(AggregateError::MissingDimension)?;
            let expression = match column {
                "executionSource" => EXECUTION_SOURCE_PROJECTION.to_owned(),
                _ => format!("payload->>'{column}'"),
            };
            format!("COUNT(DISTINCT {expression})::double precision")
        }
        "avg" => format!("AVG({measure})"),
        "min" => format!("MIN({measure})"),
        "max" => format!("MAX({measure})"),
        "count" => format!("COUNT({measure})::double precision"),
        "last" => format!("(array_agg({measure} ORDER BY timestamp DESC))[1]"),
        _ => format!("SUM({measure})"),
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
    let mut binds: Vec<Bind> = Vec::new();
    let mut conditions = conditions_for(Signal::Metric, &request, None, &mut binds)?;
    // Pinned pushLabelExclusions: a labels groupBy dimension drops rows missing
    // or carrying an empty value for that key.
    let mut resolved: Vec<ResolvedDim> = resolved.to_vec();
    for dim in resolved.iter_mut() {
        if dim.kind == DimKind::Label {
            binds.push(Bind::Text(dim.key.clone()));
            let index = binds.len();
            let expression = format!("payload->'labels'->>${index}");
            dim.expression = expression;
            dim.label_bind = Some(index);
            conditions.push(format!("payload->'labels'->>${index} IS NOT NULL"));
            conditions.push(format!("payload->'labels'->>${index} <> ''"));
        }
    }
    let select_sql = grouped_query(&bucket_expression, &aggregate_expression, &conditions, &resolved);
    let mut query = sqlx::query(&select_sql);
    for bind in &binds {
        query = match bind {
            Bind::Text(value) => query.bind(value.clone()),
            Bind::TextArray(values) => query.bind(values.clone()),
            Bind::Timestamp(value) => query.bind(*value),
            Bind::Json(value) => query.bind(value.clone()),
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
        if let Some(unit) = cost_unit.as_ref().filter(|unit| !unit.is_empty()) {
            overall_cost_units.insert(unit.clone());
        }
        if resolved.is_empty() {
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
                            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": DATE_DOMAIN})));
                        }
                        Err(ObserverDateError::Zone(_)) => {
                            return Ok((StatusCode::SERVICE_UNAVAILABLE, json!({"error": DATE_LABEL_UNAVAILABLE})));
                        }
                    };
                    name_parts.push(label);
                    raw_tuple.push(json!(millis));
                }
                DimKind::Numeric => {
                    let number: Option<f64> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(number.map_or_else(String::new, js_number_string));
                    raw_tuple.push(finite_or_null(number));
                }
                DimKind::Text | DimKind::Label => {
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
                series.push(SeriesAccumulator {
                    name,
                    points: Vec::new(),
                    cost_units: HashSet::new(),
                });
                *entry.insert(index)
            }
        };
        if let Some(unit) = cost_unit.filter(|unit| !unit.is_empty()) {
            series[index].cost_units.insert(unit);
        }
        series[index].points.push(point);
    }
    let series = if resolved.is_empty() {
        let name = validated.names.join("|");
        let cost_unit = single_cost_unit(&overall_cost_units);
        vec![json!({
            "name": name,
            "costUnit": cost_unit,
            "points": points,
        })]
    } else {
        series
            .iter()
            .map(|acc| json!({
                "name": acc.name,
                "costUnit": single_cost_unit(&acc.cost_units),
                "points": acc.points,
            }))
            .collect::<Vec<_>>()
    };
    Ok((StatusCode::OK, json!({"series": series})))
}

fn single_cost_unit(units: &HashSet<String>) -> Value {
    if units.len() == 1 {
        units.iter().next().map_or(Value::Null, |unit| json!(unit))
    } else {
        Value::Null
    }
}

fn grouped_query(
    bucket: &str,
    aggregate: &str,
    conditions: &[String],
    dimensions: &[ResolvedDim],
) -> String {
    let mut select = vec![
        format!("{bucket} AS bucket_start"),
        format!("{aggregate} AS aggregation_value"),
        format!("{COST_SUM_EXPRESSION} AS agg_estimatedcost"),
        format!("{COST_UNIT_EXPRESSION} AS agg_costunit"),
    ];
    let mut grouping = vec!["bucket_start".to_owned()];
    let mut projected = vec![
        masked_date_projection("bucket_start", "bucket_ms"),
        "aggregation_value".to_owned(),
        "agg_estimatedcost".to_owned(),
        "agg_costunit".to_owned(),
    ];
    let mut lengths = vec!["0::bigint".to_owned()];
    let mut oversized = vec!["false".to_owned()];
    let mut invalid_dates = vec![outside_date_domain("bucket_start")];
    for (index, dim) in dimensions.iter().enumerate() {
        let alias = format!("group_by_{index}");
        select.push(format!("{} AS {alias}", dim.expression));
        grouping.push(alias.clone());
        match dim.kind {
            DimKind::Timestamp => {
                let millis = format!("floor(extract(epoch FROM {alias}) * 1000)");
                invalid_dates.push(outside_date_domain(&millis));
                projected.push(masked_date_projection(&millis, &alias));
            }
            DimKind::Numeric => projected.push(alias),
            DimKind::Text | DimKind::Label => {
                lengths.push(format!("COALESCE(octet_length({alias}), 0)::bigint"));
                oversized.push(format!(
                    "COALESCE(length({alias}) > {MAX_DIMENSION_CHARS}, false)"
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