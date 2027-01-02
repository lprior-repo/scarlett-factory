use super::factory_js_text;
use super::observability_analytics::{
    ENTITY_TYPE_ISSUE, ENTITY_TYPES, FILTER_VALIDATION_KEYS, PUSH_EQ_KEYS, UNION_ISSUE,
    json_type_name, root_issue, static_member, string_issue, string_issue_message,
};
use super::observability_numeric_aggregate::{
    AggregateError, DOMAIN_UNAVAILABLE, QUERY_DEADLINE, REVIEW_STATUSES, STATEMENT_TIMEOUT_SQL,
    TABLE, enum_issue, percentile_interval,
};
use super::observability_scope::ObservabilityScope;
pub(super) use super::observability_score_filters::Bind;
use super::observability_score_filters::{
    Filters, apply_filters, boolean_field, coerce_epoch_ms, time_bound,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use tokio::sync::Semaphore;

use super::observability_analytics::{
    MAX_PERCENTILES, bucket_expression, encode, interval_seconds, max_buckets, validate_percentiles,
};

static ADMISSION: &Semaphore = &super::observability_analytics::OBSERVABILITY_ADMISSION;
pub(super) const FEEDBACK_MEASURE: &str = "CASE WHEN jsonb_typeof(payload->'value')='number' THEN CASE WHEN abs((payload->'value')::numeric) <= 1.7976931348623157e308 THEN CASE WHEN pg_input_is_valid(payload->>'value', 'double precision') THEN (payload->>'value')::double precision WHEN abs((payload->'value')::numeric) < 1 THEN 0::double precision END END END";
pub(super) const FEEDBACK_MEASURE_GATE: &str = "jsonb_typeof(payload->'value')='number' AND abs((payload->'value')::numeric) <= 1.7976931348623157e308";
pub(super) const FEEDBACK_SOURCE_EQ_PROJECTION: &str =
    "COALESCE(payload->>'feedbackSource', payload->>'source', '')";
pub(super) const FEEDBACK_REVIEW_STATUS_PROJECTION: &str =
    "COALESCE(payload->>'reviewStatus', 'needs-review')";

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, String)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(factory_js_text::json_type(body.as_ref()));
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
                &json!({"error":"Feedback percentiles resource limit exceeded: too many percentiles"}),
            ),
        )));
    }
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Feedback percentiles is busy"})),
        )));
    };
    let (status, payload) = tokio::time::timeout_at(deadline, percentiles(pool, scope, &request))
        .await
        .map_err(|_| AggregateError::Deadline("feedback percentiles"))??;
    Ok(super::observability_analytics::AdmissionReply::Complete((
        status,
        encode(&payload),
    )))
}

struct Validated {
    feedback_type: String,
    feedback_source: Option<String>,
    percentiles: Vec<f64>,
    interval: &'static str,
    filters: Option<FeedbackFilters>,
}

pub(super) struct FeedbackFilters {
    pub(super) inner: Filters,
    pub(super) feedback_type: Option<FeedbackTypeFilter>,
    pub(super) feedback_source: Option<String>,
    pub(super) feedback_user_id: Option<String>,
    pub(super) review_status: Option<String>,
}

pub(super) enum FeedbackTypeFilter {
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
    let percentiles = validate_percentiles(root.get("percentiles"), &mut issues);
    let interval = percentile_interval(root.get("interval"), &mut issues);
    let filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => {
            Some(validate_feedback_filters(filters_root, &mut issues))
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
        feedback_type,
        feedback_source,
        percentiles,
        interval,
        filters,
    })
}

pub(super) fn validate_feedback_filters(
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
    let feedback_user_id = string_field_path(
        filters_root,
        "feedbackUserId",
        "filters.feedbackUserId",
        issues,
    );
    let review_status = filters_root.get("reviewStatus").and_then(|value| {
        let status = value
            .as_str()
            .and_then(|name| static_member(&REVIEW_STATUSES, name));
        if status.is_none() {
            issues.push((
                "filters.reviewStatus".to_owned(),
                enum_issue(&REVIEW_STATUSES),
            ));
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

pub(super) fn string_field_path(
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

pub(super) fn feedback_conditions(
    conditions: &mut Vec<String>,
    binds: &mut Vec<Bind>,
    scope: &ObservabilityScope,
    feedback_type: &str,
    feedback_source: Option<&str>,
    filters: Option<&FeedbackFilters>,
) -> Result<(), AggregateError> {
    conditions.extend([
        "kind='feedback'".to_owned(),
        scope.event_predicate(""),
        FEEDBACK_MEASURE_GATE.to_owned(),
    ]);
    binds.push(Bind::Text(feedback_type.to_owned()));
    conditions.push(format!("payload->>'feedbackType' = ${}::text", binds.len()));
    if let Some(source) = feedback_source {
        binds.push(Bind::Text(source.to_owned()));
        conditions.push(format!(
            "{FEEDBACK_SOURCE_EQ_PROJECTION} = ${}::text",
            binds.len()
        ));
    }
    if let Some(filters) = filters {
        if let Some(start_ms) = filters.inner.start_ms {
            conditions.push(time_bound(
                binds,
                start_ms,
                filters.inner.start_exclusive,
                true,
            )?);
        }
        if let Some(end_ms) = filters.inner.end_ms {
            conditions.push(time_bound(
                binds,
                end_ms,
                filters.inner.end_exclusive,
                false,
            )?);
        }
        apply_filters(conditions, binds, &filters.inner);
        match &filters.feedback_type {
            Some(FeedbackTypeFilter::Single(value)) => {
                binds.push(Bind::Text(value.clone()));
                conditions.push(format!("payload->>'feedbackType' = ${}::text", binds.len()));
            }
            Some(FeedbackTypeFilter::Multiple(ids)) if !ids.is_empty() => {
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
            binds.push(Bind::Text(source.to_owned()));
            conditions.push(format!(
                "{FEEDBACK_SOURCE_EQ_PROJECTION} = ${}::text",
                binds.len()
            ));
        }
        if let Some(user_id) = filters
            .feedback_user_id
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            binds.push(Bind::Text(user_id.to_owned()));
            conditions.push(format!(
                "payload->>'feedbackUserId' = ${}::text",
                binds.len()
            ));
        }
        if let Some(status) = &filters.review_status {
            binds.push(Bind::Text(status.clone()));
            conditions.push(format!(
                "{FEEDBACK_REVIEW_STATUS_PROJECTION} = ${}::text",
                binds.len()
            ));
        }
    }
    Ok(())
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
                tracing::warn!(%finalize_error, "Feedback percentiles transaction did not close cleanly");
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
    let mut conditions: Vec<String> = Vec::new();
    let mut binds: Vec<Bind> = Vec::new();
    feedback_conditions(
        &mut conditions,
        &mut binds,
        scope,
        &request.feedback_type,
        request.feedback_source.as_deref(),
        request.filters.as_ref(),
    )?;
    let bucket = bucket_expression(interval_seconds(request.interval));
    let max_buckets = max_buckets(request.percentiles.len());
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
    super::observability_numeric_aggregate::percentile_response(
        &rows,
        &request.percentiles,
        "Feedback percentiles result exceeds the response budget",
        db_error,
    )
}

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "feedback percentiles",
        source,
    }
}
