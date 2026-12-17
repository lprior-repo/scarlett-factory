use super::factory_js_text;
use super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, finite_or_null,
};
use super::observability_score_filters::{
    BASELINE_CONDITION, Bind, ENTITY_TYPES, ENTITY_TYPE_ISSUE, FILTER_VALIDATION_KEYS, Filters,
    PUSH_EQ_KEYS, UNION_ISSUE, apply_filters, boolean_field, coerce_epoch_ms, json_type_name,
    root_issue, static_member, string_issue, string_issue_message, time_bound,
};
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};
use tokio::sync::Semaphore;
use tokio::time::Duration;

const QUERY_DEADLINE: Duration = Duration::from_secs(5);
static ADMISSION: Semaphore = Semaphore::const_new(2);
const MAX_PERCENTILES: usize = 4096;
const MAX_TOTAL_POINTS: usize = 100_000;
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const INTERVAL_ISSUE: &str = "Invalid option: expected one of \"1m\"|\"5m\"|\"15m\"|\"1h\"|\"1d\"";
const REVIEW_STATUS_ISSUE: &str = "Invalid option: expected one of \"needs-review\"|\"reviewed\"";
const INTERVALS: [&str; 5] = ["1m", "5m", "15m", "1h", "1d"];
const REVIEW_STATUSES: [&str; 2] = ["needs-review", "reviewed"];
const FEEDBACK_MEASURE: &str = "(payload->>'value')::double precision";
const FEEDBACK_MEASURE_GATE: &str =
    "jsonb_typeof(payload->'value')='number' AND abs((payload->'value')::numeric) <= 1.7976931348623157e308";
const FEEDBACK_SOURCE_EQ_PROJECTION: &str =
    "COALESCE(payload->>'feedbackSource', payload->>'source', '')";
const FEEDBACK_REVIEW_STATUS_PROJECTION: &str =
    "COALESCE(payload->>'reviewStatus', 'needs-review')";

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, String), AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(factory_js_text::json_type(body.as_ref()));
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
            encode(&json!({"error":"Feedback percentiles resource limit exceeded: too many percentiles"})),
        ));
    }
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Feedback percentiles is busy"})),
        ));
    };
    let (status, payload) = tokio::time::timeout(QUERY_DEADLINE, percentiles(pool, &request))
        .await
        .map_err(|_| AggregateError::Deadline("feedback percentiles"))??;
    Ok((status, encode(&payload)))
}

struct Validated {
    feedback_type: String,
    feedback_source: Option<String>,
    percentiles: Vec<f64>,
    interval: &'static str,
    filters: Option<FeedbackFilters>,
}

struct FeedbackFilters {
    inner: Filters,
    feedback_type: Option<FeedbackTypeFilter>,
    feedback_source: Option<String>,
    feedback_user_id: Option<String>,
    review_status: Option<String>,
}

enum FeedbackTypeFilter {
    Single(String),
    Multiple(Vec<String>),
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let feedback_type = match root.get("feedbackType") {
        Some(Value::String(value)) => value.clone(),
        other => {
            issues.push(string_issue("feedbackType", other));
            String::new()
        }
    };
    let feedback_source = match root.get("feedbackSource") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        other => {
            issues.push(string_issue("feedbackSource", other));
            None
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
        Some(Value::Object(filters_root)) => Some(validate_feedback_filters(filters_root, &mut issues)),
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
        feedback_type,
        feedback_source,
        percentiles,
        interval,
        filters,
    })
}

fn validate_feedback_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> FeedbackFilters {
    let mut start_ms = None;
    let mut end_ms = None;
    let mut start_exclusive = false;
    let mut end_exclusive = false;
    match filters_root.get("timestamp") {
        None => {}
        Some(Value::Object(range)) => {
            start_ms = coerce_epoch_ms(range.get("start"), "filters.timestamp.start", issues);
            end_ms = coerce_epoch_ms(range.get("end"), "filters.timestamp.end", issues);
            start_exclusive = boolean_field(
                range,
                "startExclusive",
                "filters.timestamp.startExclusive",
                issues,
            );
            end_exclusive = boolean_field(
                range,
                "endExclusive",
                "filters.timestamp.endExclusive",
                issues,
            );
        }
        Some(other) => issues.push((
            "filters.timestamp".to_owned(),
            format!(
                "Invalid input: expected object, received {}",
                json_type_name(other)
            ),
        )),
    }
    let mut validated: Vec<(&'static str, String)> =
        Vec::with_capacity(FILTER_VALIDATION_KEYS.len());
    let mut execution_source: Option<String> = None;
    for (key, is_enum) in FILTER_VALIDATION_KEYS {
        let Some(value) = filters_root.get(key) else {
            continue;
        };
        if is_enum {
            match value.as_str() {
                Some(name) if ENTITY_TYPES.contains(&name) => {
                    validated.push((key, name.to_owned()))
                }
                _ => issues.push((format!("filters.{key}"), ENTITY_TYPE_ISSUE.to_owned())),
            }
            continue;
        }
        match value {
            Value::String(text) => {
                if key == "executionSource" {
                    execution_source = Some(text.clone());
                }
                validated.push((key, text.clone()));
            }
            other => issues.push((format!("filters.{key}"), string_issue_message(Some(other)))),
        }
    }
    let mut tags: Vec<String> = Vec::new();
    match filters_root.get("tags") {
        None => {}
        Some(Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(tag) => tags.push(tag.clone()),
                    other => issues.push((
                        format!("filters.tags.{index}"),
                        string_issue_message(Some(other)),
                    )),
                }
            }
        }
        Some(other) => issues.push((
            "filters.tags".to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                json_type_name(other)
            ),
        )),
    }
    let feedback_type = match filters_root.get("feedbackType") {
        None => None,
        Some(Value::String(text)) => Some(FeedbackTypeFilter::Single(text.clone())),
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            let mut failed = false;
            for item in items {
                match item {
                    Value::String(id) => ids.push(id.clone()),
                    _ => {
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                issues.push(("filters.feedbackType".to_owned(), UNION_ISSUE.to_owned()));
                None
            } else {
                Some(FeedbackTypeFilter::Multiple(ids))
            }
        }
        Some(_) => {
            issues.push(("filters.feedbackType".to_owned(), UNION_ISSUE.to_owned()));
            None
        }
    };
    let preferred = string_field_path(
        filters_root,
        "feedbackSource",
        "filters.feedbackSource",
        issues,
    );
    let source = string_field_path(filters_root, "source", "filters.source", issues);
    let feedback_source = preferred.or_else(|| source.clone());
    let feedback_user_id =
        string_field_path(filters_root, "feedbackUserId", "filters.feedbackUserId", issues);
    let review_status = filters_root.get("reviewStatus").and_then(|value| {
        let status = value
            .as_str()
            .and_then(|name| static_member(&REVIEW_STATUSES, name));
        if status.is_none() {
            issues.push(("filters.reviewStatus".to_owned(), REVIEW_STATUS_ISSUE.to_owned()));
        }
        status.map(str::to_owned)
    });
    let mut eq: Vec<(String, String)> = Vec::new();
    for key in PUSH_EQ_KEYS {
        if let Some((_, value)) = validated.iter().find(|(name, _)| *name == key) {
            eq.push((key.to_owned(), value.clone()));
        }
    }
    if let Some(resolved) = execution_source.as_deref().or(source.as_deref()) {
        eq.push(("executionSource".to_owned(), resolved.to_owned()));
    }
    FeedbackFilters {
        inner: Filters {
            start_ms,
            end_ms,
            start_exclusive,
            end_exclusive,
            eq,
            tags,
            scorer_filter: None,
            score_source: None,
            metadata: None,
        },
        feedback_type,
        feedback_source,
        feedback_user_id,
        review_status,
    }
}

fn string_field_path(
    root: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<String> {
    match root.get(key) {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            issues.push(string_issue(field, Some(other)));
            None
        }
    }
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
                tracing::warn!(%finalize_error, "Feedback percentiles transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
    let mut conditions: Vec<String> = vec![
        "kind='feedback'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        FEEDBACK_MEASURE_GATE.to_owned(),
    ];
    let mut binds: Vec<Bind> = Vec::new();
    binds.push(Bind::Text(request.feedback_type.clone()));
    conditions.push(format!("payload->>'feedbackType' = ${}::text", binds.len()));
    if let Some(source) = &request.feedback_source {
        binds.push(Bind::Text(source.clone()));
        conditions.push(format!("{FEEDBACK_SOURCE_EQ_PROJECTION} = ${}::text", binds.len()));
    }
    if let Some(filters) = &request.filters {
        if let Some(start_ms) = filters.inner.start_ms {
            conditions.push(time_bound(
                &mut binds,
                start_ms,
                filters.inner.start_exclusive,
                true,
            )?);
        }
        if let Some(end_ms) = filters.inner.end_ms {
            conditions.push(time_bound(
                &mut binds,
                end_ms,
                filters.inner.end_exclusive,
                false,
            )?);
        }
        apply_filters(&mut conditions, &mut binds, &filters.inner);
        match &filters.feedback_type {
            Some(FeedbackTypeFilter::Single(value)) => {
                binds.push(Bind::Text(value.clone()));
                conditions.push(format!("payload->>'feedbackType' = ${}::text", binds.len()));
            }
            Some(FeedbackTypeFilter::Multiple(ids)) if !ids.is_empty() => {
                binds.push(Bind::TextArray(ids.clone()));
                conditions.push(format!(
                    "payload->>'feedbackType' = ANY(${0}::text[])",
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
            binds.push(Bind::Text(source.to_owned()));
            conditions.push(format!("{FEEDBACK_SOURCE_EQ_PROJECTION} = ${}::text", binds.len()));
        }
        if let Some(user_id) = filters
            .feedback_user_id
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            binds.push(Bind::Text(user_id.to_owned()));
            conditions.push(format!("payload->>'feedbackUserId' = ${}::text", binds.len()));
        }
        if let Some(status) = &filters.review_status {
            binds.push(Bind::Text(status.clone()));
            conditions.push(format!(
                "{FEEDBACK_REVIEW_STATUS_PROJECTION} = ${}::text",
                binds.len()
            ));
        }
    }
    let seconds = interval_seconds(request.interval);
    let bucket = format!("to_timestamp(floor(extract(epoch FROM timestamp) / {seconds}) * {seconds})");
    let max_buckets = MAX_TOTAL_POINTS / request.percentiles.len().max(1);
    let percentile_bind = binds.len() + 1;
    binds.push(Bind::PercentileArray(request.percentiles.clone()));
    let sql = format!(
        "SELECT {bucket} AS bucket, COALESCE(percentile_cont(${percentile_bind}::float8[]) WITHIN GROUP (ORDER BY {FEEDBACK_MEASURE}), ARRAY[]::float8[]) AS \"values\" FROM {TABLE} WHERE {} GROUP BY bucket ORDER BY bucket LIMIT {}",
        conditions.join(" AND "),
        max_buckets + 1
    );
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
    if rows.len() > max_buckets {
        return Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Feedback percentiles result exceeds the response budget"}),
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

fn encode(payload: &Value) -> String {
    let mut body = String::new();
    mastra_contracts::js_json::write_js_value(payload, &mut body);
    body
}

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "feedback percentiles",
        source,
    }
}