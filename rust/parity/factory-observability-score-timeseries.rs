use std::collections::HashMap;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use factory_decisions::js_date::to_iso_string;
use futures_util::TryStreamExt;
use mastra_contracts::js_json::write_js_value;
use serde_json::{Value, json};
use sqlx::{Connection, Row, postgres::PgPool, sqlx};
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
const REQUIRED_ISSUE: &str = "Required";
const GROUP_BY_THROW: &str = "groupBy.map is not a function";
const GROUP_BY_COLUMN_THROW: &str = "Invalid groupBy column(s): ";
const GROUP_BY_TOO_SMALL: &str = "Too small: expected array to have >=1 items";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const STORAGE_UNAVAILABLE: &str = "Score time series storage unavailable";
const BUSY_MESSAGE: &str = "Score time series is busy";
const GROUP_BY_BUDGET: &str = "Score time series groupBy dimension budget exceeded";
const RESPONSE_BUDGET: &str = "Score time series result exceeds the response budget";
const DIMENSION_BUDGET: &str = "Score time series dimension value exceeds the response budget";
const OVERWIDTH_MARKER: &str = "__score_dimension_overwidth__";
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
const TYPED_GROUP_BY_KEYS: [&str; 33] = [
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

struct ResolvedDim {
    key: String,
    expression: String,
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    source_display: Option<String>,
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
            match values.as_slice() {
                [single] => validated.score_source = Some(single.clone()),
                _ => {
                    validated.source_display = Some(values.join(","));
                    validated.score_source = Some(pg_array_text(values));
                }
            }
        }
    }
    if validated.group_by.is_empty() {
        if let Some(values) = projection.get("groupBy") {
            match values.as_slice() {
                [single] if single.is_empty() => {}
                [single] => validated.group_by_string = true,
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
        Some(_) => {
            issues.push(("interval".to_owned(), INTERVAL_ISSUE.to_owned()));
            "1h"
        }
        None => {
            issues.push(("interval".to_owned(), REQUIRED_ISSUE.to_owned()));
            "1h"
        }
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
        Some(_) => {
            issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
            "avg"
        }
        None => {
            issues.push(("aggregation".to_owned(), REQUIRED_ISSUE.to_owned()));
            "avg"
        }
    };
    let filters = match root.get("filters") {
        Some(Value::Object(filters)) => Some(validate_filters(filters, &mut issues)),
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
    if !issues.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues.into_iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>()}),
        ));
    }
    Ok(Validated {
        scorer_id,
        score_source,
        source_display: None,
        interval_key,
        aggregation,
        filters,
        group_by,
        group_by_string: false,
    })
}

fn resolve_group_by(keys: &[String]) -> Result<Vec<ResolvedDim>, AggregateError> {
    let mut resolved: Vec<ResolvedDim> = Vec::with_capacity(keys.len());
    for key in keys {
        if !TYPED_GROUP_BY_KEYS.contains(&key.as_str()) {
            return Err(AggregateError::PinnedStorage(format!(
                "{GROUP_BY_COLUMN_THROW}{key}"
            )));
        }
        let expression = match key.as_str() {
            "timestamp" => "timestamp".to_owned(),
            "score" => SCORE_EXPRESSION.to_owned(),
            _ => format!("payload->>'{key}'"),
        };
        resolved.push(ResolvedDim {
            key: key.clone(),
            expression,
        });
    }
    Ok(resolved)
}

async fn timeseries(
    pool: &PgPool,
    validated: &Validated,
    resolved: &[ResolvedDim],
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
        fetch(&mut transaction, validated, resolved).await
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
) -> Result<(StatusCode, Value), AggregateError> {
    let seconds = match validated.interval_key {
        "1m" => 60,
        "5m" => 300,
        "15m" => 900,
        "1d" => 86400,
        _ => 3600,
    };
    let bucket_expression =
        format!("to_timestamp(floor(extract(epoch FROM timestamp) / {seconds}) * {seconds})");
    let aggregate_expression = match validated.aggregation {
        "sum" | "count_distinct" => format!("SUM({SCORE_EXPRESSION})"),
        "avg" => format!("AVG({SCORE_EXPRESSION})"),
        "min" => format!("MIN({SCORE_EXPRESSION})"),
        "max" => format!("MAX({SCORE_EXPRESSION})"),
        "count" => format!("COUNT({SCORE_EXPRESSION})::double precision"),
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
    if let Some(source) = &validated.score_source {
        binds.push(Bind::Text(source.clone()));
        conditions.push(format!("{SOURCE_PROJECTION} = ${}::text", binds.len()));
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
    let mut group_parts: Vec<String> = vec!["bucket_start".to_owned()];
    for (index, dim) in resolved.iter().enumerate() {
        let alias = format!("group_by_{index}");
        if dim.key == "timestamp" || dim.key == "score" {
            select_parts.push(format!("{} AS {alias}", dim.expression));
        } else {
            select_parts.push(format!(
                "CASE WHEN length({}) > {} THEN '{}' ELSE {} END AS {alias}",
                dim.expression, MAX_DIMENSION_CHARS, OVERWIDTH_MARKER, dim.expression
            ));
            select_parts.push(format!(
                "(length({}) > {}) AS over_{index}",
                dim.expression, MAX_DIMENSION_CHARS
            ));
        }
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
    let mut stream = query.fetch(&mut *transaction);
    let mut points: Vec<Value> = Vec::new();
    let mut series: Vec<Value> = Vec::new();
    let mut series_index: HashMap<String, usize> = HashMap::new();
    let mut cumulative_bytes: usize = 0;
    let mut row_count: usize = 0;
    let mut scratch = String::new();
    while let Some(row) = stream.try_next().await.map_err(classify)? {
        row_count += 1;
        let bucket: DateTime<Utc> = row.try_get("bucket_start").map_err(classify)?;
        let value: Option<f64> = row.try_get("aggregation_value").map_err(classify)?;
        let point = json!({
            "timestamp": to_iso_string(bucket.timestamp_millis()),
            "value": finite_or_null(Some(value.unwrap_or(0.0))),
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
        let mut raw_tuple: Vec<Value> = Vec::with_capacity(resolved.len());
        for (index, dim) in resolved.iter().enumerate() {
            let alias = format!("group_by_{index}");
            match dim.key.as_str() {
                "timestamp" => {
                    let moment: DateTime<Utc> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(
                        moment
                            .format("%a %b %-d %Y %H:%M:%S GMT+0000 (UTC)")
                            .to_string(),
                    );
                    raw_tuple.push(json!(to_iso_string(moment.timestamp_millis())));
                }
                "score" => {
                    let score: Option<f64> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(score.map_or_else(String::new, js_number_text));
                    raw_tuple.push(score.map_or(Value::Null, |value| json!(value)));
                }
                _ => {
                    let overwidth: bool = row
                        .try_get(format!("over_{index}").as_str())
                        .map_err(classify)?;
                    if overwidth {
                        return Ok((
                            StatusCode::SERVICE_UNAVAILABLE,
                            json!({"error": DIMENSION_BUDGET}),
                        ));
                    }
                    let text: Option<String> = row.try_get(alias.as_str()).map_err(classify)?;
                    name_parts.push(text.clone().unwrap_or_default());
                    raw_tuple.push(text.map_or(Value::Null, |text| json!(text)));
                }
            }
        }
        cumulative_bytes += name_parts.iter().map(String::len).sum::<usize>();
        if cumulative_bytes > MAX_RESPONSE_BYTES {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": RESPONSE_BUDGET}),
            ));
        }
        let key = raw_tuple.to_string();
        let index = *series_index.entry(key).or_insert_with(|| {
            series.push(json!({"name": name_parts.join("|"), "points": Vec::<Value>::new()}));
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
        let name = match validated
            .source_display
            .as_deref()
            .or(validated.score_source.as_deref())
        {
            Some(source) => format!("{}|{source}", validated.scorer_id),
            None => validated.scorer_id.clone(),
        };
        series.push(json!({"name": name, "points"}));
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
