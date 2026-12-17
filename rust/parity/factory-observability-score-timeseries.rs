use std::collections::HashMap;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use factory_decisions::js_date::to_iso_string;
use futures_util::TryStreamExt;
use mastra_contracts::js_json::write_js_value;
use serde_json::{Value, json};
use sqlx::error::DatabaseError;
use sqlx::{Row, postgres::PgPool, sqlx};
use tokio::sync::Semaphore;
use tokio::time::Duration;

use super::factory_hono_query::{pg_array_text, project};
use super::factory_js_text::json_type;
use super::factory_observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, finite_or_null,
};
use super::factory_observability_score_filters::{
    BASELINE_CONDITION, Bind, Filters, MEASURE_GATE, apply_filters, json_type_name, root_issue,
    string_issue, time_bound, validate_filters,
};

const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const GROUP_BY_THROW: &str = "groupBy.map is not a function";
const GROUP_BY_COLUMN_THROW: &str = "Invalid groupBy column(s): ";
const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const STORAGE_UNAVAILABLE: &str = "Score time series storage unavailable";
const BUSY_MESSAGE: &str = "Score time series is busy";
const GROUP_BY_BUDGET: &str = "Score time series groupBy dimension budget exceeded";
const RESPONSE_BUDGET: &str = "Score time series result exceeds the response budget";
const DIMENSION_BUDGET: &str = "Score time series dimension value exceeds the response budget";
const SCORE_EXPRESSION: &str = "(payload->>'score')::double precision";
const SOURCE_PROJECTION: &str = "COALESCE(payload->>'scoreSource', payload->>'source')";
const QUERY_DEADLINE: Duration = Duration::from_secs(5);
const MAX_TOTAL_POINTS: usize = 20_000;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIMENSION_CHARS: usize = 4096;
const MAX_GROUP_BY_KEYS: usize = 16;

static ADMISSION: Semaphore = Semaphore::const_new(2);

const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];
const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];
const TYPED_GROUP_BY_KEYS: [&str; 34] = [
    "traceId",
    "spanId",
    "entityType",
    "entityName",
    "entityVersionId",
    "parentEntityType",
    "parentEntityName",
    "parentEntityVersionId",
    "rootEntityType",
    "rootEntityName",
    "rootEntityVersionId",
    "userId",
    "organizationId",
    "resourceId",
    "runId",
    "sessionId",
    "threadId",
    "requestId",
    "experimentId",
    "environment",
    "serviceName",
    "scorerId",
    "scoreSource",
    "source",
    "executionSource",
    "timestamp",
    "score",
    "latencyMs",
    "status",
    "tags",
    "metadata",
    "model",
    "inputTokens",
    "scoreId",
];

struct ResolvedDim {
    key: String,
    expression: String,
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    score_source_array: Option<String>,
    interval_key: &'static str,
    aggregation: &'static str,
    filters: Option<Filters>,
    group_by: Vec<String>,
    group_by_string: bool,
}

pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    local: bool,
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
    let resolved = resolve_group_by(&validated.group_by, validated.interval_key)?;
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
        tokio::time::timeout(QUERY_DEADLINE, timeseries(pool, &validated, &resolved))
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
    let projection = project(query, &["scoreSource", "groupBy"]);
    if validated.score_source.is_none() {
        if let Some(values) = projection.get("scoreSource") {
            validated.score_source = match values.as_slice() {
                [value] => Some(value.clone()),
                _ => Some(pg_array_text(values)),
            };
            if values.len() > 1 {
                validated.score_source_array = Some(pg_array_text(values));
                validated.score_source = None;
            }
        }
    }
    if validated.group_by.is_empty() && !validated.group_by_string {
        if let Some(values) = projection.get("groupBy") {
            match values.as_slice() {
                [value] => validated.group_by_string = true,
                _ => validated.group_by = values.clone(),
            }
        }
    }
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let scorer_id = match root.get("scorerId") {
        Some(Value::String(scorer_id)) => scorer_id.clone(),
        other => {
            issues.push(string_issue("scorerId", other));
            String::new()
        }
    };
    let score_source = match root.get("scoreSource") {
        Some(Value::String(source)) => Some(source.clone()),
        other => {
            issues.push(string_issue("scoreSource", other));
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
        None => "1h",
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
        None => "avg",
    };
    let filters = match root.get("filters") {
        Some(Value::Object(filters)) => Some(validate_filters(filters, &mut issues)),
        Some(Value::Null) => None,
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
    let mut group_by_string = false;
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
        Some(Value::String(_)) => group_by_string = true,
        Some(Value::Null) => {}
        Some(other) => issues.push((
            "groupBy".to_owned(),
            format!(
                "Invalid input: expected array of strings or a comma-separated string, received {}",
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
        scorer_id,
        score_source,
        score_source_array: None,
        interval_key,
        aggregation,
        filters,
        group_by,
        group_by_string,
    })
}

fn resolve_group_by(
    keys: &[String],
    interval_key: &str,
) -> Result<Vec<ResolvedDim>, (StatusCode, Value)> {
    let mut resolved: Vec<ResolvedDim> = Vec::with_capacity(keys.len());
    for key in keys {
        if key == "metadata" || key == "tags" {
            return Err(column_throw(key));
        }
        if TYPED_GROUP_BY_KEYS.contains(&key.as_str()) {
            let expression = match key.as_str() {
                "timestamp" => format!("date_trunc('{interval_key}', timestamp)"),
                "score" => SCORE_EXPRESSION.to_owned(),
                _ => format!("payload->>'{key}'"),
            };
            resolved.push(ResolvedDim {
                key: key.clone(),
                expression,
            });
        } else {
            return Err(column_throw(key));
        }
    }
    Ok(resolved)
}

fn column_throw(key: &str) -> (StatusCode, Value) {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": format!("{GROUP_BY_COLUMN_THROW}{key}")}),
    )
}

async fn timeseries(
    pool: &PgPool,
    validated: &Validated,
    resolved: &[ResolvedDim],
) -> Result<(StatusCode, Value), AggregateError> {
    let bucket_expression = format!("date_trunc('{}', timestamp)", validated.interval_key);
    let aggregate_expression = match validated.aggregation {
        "sum" | "count_distinct" => format!("SUM({SCORE_EXPRESSION})"),
        "avg" => format!("AVG({SCORE_EXPRESSION})"),
        "min" => format!("MIN({SCORE_EXPRESSION})"),
        "max" => format!("MAX({SCORE_EXPRESSION})"),
        "count" => "COUNT(*)".to_owned(),
        _ => format!("(array_agg({SCORE_EXPRESSION} ORDER BY timestamp DESC))[1]"),
    };
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        MEASURE_GATE.to_owned(),
    ];
    let mut binds: Vec<Bind> = Vec::new();
    binds.push(Bind::Text(validated.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    if let Some(source) = validated
        .score_source
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        binds.push(Bind::Text(source.to_owned()));
        conditions.push(format!("{SOURCE_PROJECTION} = ${}::text", binds.len()));
    }
    if let Some(array_literal) = &validated.score_source_array {
        binds.push(Bind::Text(array_literal.clone()));
        conditions.push(format!(
            "{SOURCE_PROJECTION} = ANY(${1}::text[])",
            binds.len()
        ));
    }
    if let Some(filters) = &validated.filters {
        if let Some(start_ms) = filters.start_ms {
            conditions.push(time_bound(
                &mut binds,
                start_ms,
                filters.start_exclusive,
                true,
            )?);
        }
        if let Some(end_ms) = filters.end_ms {
            conditions.push(time_bound(
                &mut binds,
                end_ms,
                filters.end_exclusive,
                false,
            )?);
        }
        apply_filters(&mut conditions, &mut binds, filters);
    }
    let where_sql = conditions.join(" AND ");
    let mut select_parts: Vec<String> = vec![
        format!("{bucket_expression} AS bucket_start"),
        format!("{aggregate_expression} AS aggregation_value"),
    ];
    let mut group_parts: Vec<String> = vec![bucket_expression];
    for (index, dim) in resolved.iter().enumerate() {
        let alias = format!("group_by_{index}");
        select_parts.push(format!("{} AS {alias}", dim.expression));
        group_parts.push(alias);
    }
    let group_by_sql = format!(
        " GROUP BY {} ORDER BY bucket_start ASC LIMIT {}",
        group_parts.join(", "),
        MAX_TOTAL_POINTS + 1
    );
    let select_sql = format!(
        "SELECT {} FROM scarlett_observability_events WHERE {}{}",
        select_parts.join(", "),
        where_sql,
        group_by_sql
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
    sqlx::query(STATEMENT_TIMEOUT_SQL)
        .fetch_one(pool)
        .await
        .map_err(classify)?;
    let mut stream = query.fetch(pool);
    let mut points: Vec<Value> = Vec::new();
    let mut series: Vec<Value> = Vec::new();
    let mut series_index: HashMap<String, usize> = HashMap::new();
    let mut cumulative_bytes: usize = 0;
    let mut row_count: usize = 0;
    let mut scratch = String::new();
    let ungrouped_name = match validated
        .score_source
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        Some(source) => format!("{}|{source}", validated.scorer_id),
        None => validated.scorer_id.clone(),
    };
    while let Some(row) = stream.try_next().await.map_err(classify)? {
        row_count += 1;
        let bucket: DateTime<Utc> = row.try_get("bucket_start").map_err(classify)?;
        let value: Option<f64> = row.try_get("aggregation_value").map_err(classify)?;
        let point = json!({
            "timestamp": to_iso_string(bucket.timestamp_millis()),
            "value": finite_or_null(value),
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
        for (index, dim) in resolved.iter().enumerate() {
            let alias = format!("group_by_{index}");
            name_parts.push(match dim.key.as_str() {
                "timestamp" => {
                    let moment: DateTime<Utc> = row.try_get(&alias).map_err(classify)?;
                    moment
                        .format("%a %b %-d %Y %H:%M:%S GMT+0000 (UTC)")
                        .to_string()
                }
                "score" => {
                    let score: Option<f64> = row.try_get(&alias).map_err(classify)?;
                    score.map_or_else(String::new, js_number_text)
                }
                _ => {
                    let text: Option<String> = row.try_get(&alias).map_err(classify)?;
                    if let Some(text) = &text {
                        if text.len() > MAX_DIMENSION_CHARS {
                            return Ok((
                                StatusCode::SERVICE_UNAVAILABLE,
                                json!({"error": DIMENSION_BUDGET}),
                            ));
                        }
                    }
                    text.unwrap_or_default()
                }
            });
        }
        cumulative_bytes += name_parts.iter().map(String::len).sum::<usize>();
        if cumulative_bytes > MAX_RESPONSE_BYTES {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": RESPONSE_BUDGET}),
            ));
        }
        let key = name_parts.join("|");
        let index = *series_index.entry(key.clone()).or_insert_with(|| {
            let name = if name_parts.len() == 1 {
                name_parts[0].clone()
            } else {
                name_parts.join("|")
            };
            series.push(json!({"name": name, "points": Vec::<Value>::new()}));
            series.len() - 1
        });
        series[index]["points"]
            .as_array_mut()
            .map(|points| points.push(point));
    }
    if row_count > MAX_TOTAL_POINTS {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": RESPONSE_BUDGET}),
        ));
    }
    if resolved.is_empty() {
        series.push(json!({"name": ungrouped_name, "points"}));
    }
    Ok((StatusCode::OK, json!({"series": series})))
}

fn js_number_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

fn classify(source: sqlx::Error) -> AggregateError {
    match &source {
        sqlx::Error::PoolTimedOut | sqlx::Error::Io(_) => readiness(),
        sqlx::Error::Database(db)
            if matches!(
                db.code().as_ref(),
                "57014" | "53300" | "57P01" | "57P02" | "57P03"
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
