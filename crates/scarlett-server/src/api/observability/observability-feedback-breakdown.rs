use axum::http::StatusCode;
use scarlett_runtime::observation::observe::observer_datetime::{ObserverDateError, js_date_zone};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_js_text;
use super::observability_analytics::{
    AGGREGATION_ISSUE, AGGREGATIONS, FEEDBACK_GROUP_BY_COLUMNS as GROUP_BY_COLUMNS,
    GROUP_BY_INVALID_PREFIX, GROUP_BY_TOO_SMALL as GROUP_BY_MIN_ISSUE, encode_breakdown_groups,
    json_type_name, root_issue, static_member, string_issue, string_issue_message,
};
use super::observability_feedback_percentiles::{
    Bind, FEEDBACK_MEASURE, FeedbackFilters as Filters, feedback_conditions,
    validate_feedback_filters,
};
use super::observability_numeric_aggregate::{AggregateError, STATEMENT_TIMEOUT_SQL};
use super::observability_scope::ObservabilityScope;
use super::observability_score_breakdown::date;

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;
const FEEDBACK_SOURCE: &str =
    super::observability_feedback_percentiles::FEEDBACK_SOURCE_EQ_PROJECTION;
const EXECUTION_SOURCE: &str = super::observability_score_filters::EXECUTION_SOURCE_PROJECTION;
const TABLE: &str = "scarlett_observability_events";
const MAX_GROUPS: usize = 1024;
const RAW_DIMENSION_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const RESPONSE_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const OVERFLOW_ISSUE: &str = "Feedback breakdown result exceeds native limit";
const DATE_STYLE_ISSUE: &str = "Feedback breakdown timestamp rendering requires ISO DateStyle";
const DATE_DOMAIN: &str = "Feedback breakdown date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str =
    "Feedback breakdown date label is not available in the process time zone";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Vec<u8>)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, value) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            respond(status, value),
        ));
    };
    let request = match validate_body(&root) {
        Ok(request) => request,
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
    let resolved = match resolve_group_by(&request.group_by, &GROUP_BY_COLUMNS) {
        Ok(resolved) => resolved,
        Err(message) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                respond(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": message})),
            ));
        }
    };
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy(
            respond(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"Feedback breakdown is busy"}),
            ),
        ));
    };
    let outcome = tokio::time::timeout_at(deadline, breakdown(pool, scope, &request, &resolved))
        .await
        .map_err(|_| AggregateError::Deadline("feedback breakdown"))??;
    match outcome {
        FetchOutcome::Early(response) => Ok(
            super::observability_analytics::AdmissionReply::Complete(response),
        ),
        FetchOutcome::Rows(rows) => encode_groups(rows, &resolved)
            .map(super::observability_analytics::AdmissionReply::Complete),
    }
}

enum FetchOutcome {
    Rows(Vec<sqlx::postgres::PgRow>),
    Early((StatusCode, Vec<u8>)),
}

struct Validated {
    feedback_type: String,
    feedback_source: Option<String>,
    group_by: Vec<String>,
    aggregation: &'static str,
    filters: Option<Filters>,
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
    let group_by = match root.get("groupBy") {
        Some(Value::Array(items)) => {
            let mut keys = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(key) => keys.push(key.clone()),
                    other => issues.push((
                        format!("groupBy.{index}"),
                        string_issue_message(Some(other)),
                    )),
                }
            }
            if items.is_empty() {
                issues.push(("groupBy".to_owned(), GROUP_BY_MIN_ISSUE.to_owned()));
            }
            keys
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
    let aggregation = match root.get("aggregation").and_then(Value::as_str) {
        Some(name) => match static_member(&AGGREGATIONS, name) {
            Some(static_name) => static_name,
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
        group_by,
        aggregation,
        filters,
    })
}

pub(super) fn resolve_group_by(keys: &[String], columns: &[&str]) -> Result<Vec<String>, String> {
    let mut resolved = Vec::with_capacity(keys.len());
    for key in keys {
        if !columns.contains(&key.as_str()) {
            return Err(format!("{GROUP_BY_INVALID_PREFIX}{key}"));
        }
        resolved.push(key.clone());
    }
    let mut seen = std::collections::HashSet::with_capacity(resolved.len());
    resolved.retain(|key| seen.insert(key.clone()));
    Ok(resolved)
}

fn dimension_expression(key: &str) -> String {
    match key {
        "feedbackId" => "id".to_owned(),
        "valueNumber" => "measure".to_owned(),
        "timestamp" => "\"timestamp\"::text".to_owned(),
        "feedbackSource" => FEEDBACK_SOURCE.to_owned(),
        "executionSource" => EXECUTION_SOURCE.to_owned(),
        "reviewStatus" => "COALESCE(payload->>'reviewStatus', 'needs-review')".to_owned(),
        _ => format!("payload->>'{key}'"),
    }
}

async fn breakdown(
    pool: &PgPool,
    scope: &ObservabilityScope,
    request: &Validated,
    resolved: &[String],
) -> Result<FetchOutcome, AggregateError> {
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
        fetch(&mut transaction, scope, request, resolved).await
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
                tracing::warn!(%finalize_error, "Feedback breakdown transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    scope: &ObservabilityScope,
    request: &Validated,
    resolved: &[String],
) -> Result<FetchOutcome, AggregateError> {
    if resolved.iter().any(|key| key == "timestamp")
        && !iso_date_style(transaction, db_error).await?
    {
        return Ok(FetchOutcome::Early(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": DATE_STYLE_ISSUE}),
        )));
    }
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
    let where_clause = conditions.join(" AND ");
    let limit = format!("LIMIT {}", MAX_GROUPS + 1);
    let mut selection = String::new();
    let mut grouping = String::new();
    let mut bounded_projection = String::new();
    let mut raw_bytes = "0::bigint".to_owned();
    for (index, key) in resolved.iter().enumerate() {
        let expression = dimension_expression(key);
        if index > 0 {
            selection.push_str(", ");
            grouping.push_str(", ");
            bounded_projection.push_str(", ");
        }
        selection.push_str(&format!("{expression} AS group_by_{index}"));
        grouping.push_str(if key == "timestamp" {
            "\"timestamp\""
        } else {
            &expression
        });
        bounded_projection.push_str(&format!(
            "CASE WHEN NOT overflow THEN group_by_{index} END AS group_by_{index}"
        ));
        if !matches!(key.as_str(), "valueNumber" | "timestamp") {
            raw_bytes.push_str(&format!(
                " + COALESCE(octet_length(group_by_{index}), 0)::bigint"
            ));
        }
    }
    let grouped = format!(
        "SELECT {selection}, {} AS \"value\" \
         FROM (SELECT id, payload, timestamp, {FEEDBACK_MEASURE} AS measure FROM {TABLE} WHERE {where_clause}) AS samples WHERE measure IS NOT NULL \
         GROUP BY {grouping} ORDER BY \"value\" DESC NULLS LAST {limit}",
        super::observability_analytics::aggregate_numeric_expression(
            request.aggregation,
            "measure"
        )
    );
    let sql = format!(
        "WITH grouped AS MATERIALIZED ({grouped}), bounded AS (\
           SELECT *, COUNT(*) OVER () > {MAX_GROUPS} OR \
                  SUM({raw_bytes}) OVER () > {RAW_DIMENSION_BYTE_BUDGET} AS overflow \
           FROM grouped\
         ) SELECT overflow, {bounded_projection}, CASE WHEN NOT overflow THEN \"value\" END AS \"value\" \
         FROM bounded ORDER BY bounded.\"value\" DESC NULLS LAST"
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
    Ok(FetchOutcome::Rows(rows))
}

pub(super) async fn iso_date_style<F>(
    connection: &mut sqlx::PgConnection,
    db_error: F,
) -> Result<bool, AggregateError>
where
    F: FnOnce(sqlx::Error) -> AggregateError,
{
    let style: String = sqlx::query_scalar("SELECT current_setting('DateStyle')")
        .fetch_one(connection)
        .await
        .map_err(db_error)?;
    Ok(style
        .split(',')
        .next()
        .is_some_and(|style| style.trim().eq_ignore_ascii_case("ISO")))
}

fn encode_groups(
    rows: Vec<sqlx::postgres::PgRow>,
    resolved: &[String],
) -> Result<(StatusCode, Vec<u8>), AggregateError> {
    let zone = resolved
        .iter()
        .any(|key| key == "timestamp")
        .then(|| js_date_zone(Some("UTC")));
    let (status, body) = encode_breakdown_groups(
        &rows,
        resolved,
        zone,
        RESPONSE_BYTE_BUDGET,
        OVERFLOW_ISSUE,
        db_error,
        scarlett_core::contracts::js_json::write_js_value,
        encode_group,
    )?;
    Ok((status, body))
}

fn encode_group(
    row: &sqlx::postgres::PgRow,
    resolved: &[String],
    zone: Option<scarlett_runtime::observation::observe::observer_datetime::ObserverZone>,
) -> Result<Result<Value, &'static str>, AggregateError> {
    let mut dimensions = serde_json::Map::with_capacity(resolved.len());
    for (index, key) in resolved.iter().enumerate() {
        let column = format!("group_by_{index}");
        let text = match key.as_str() {
            "valueNumber" => row
                .try_get::<Option<f64>, _>(column.as_str())
                .map_err(db_error)?
                .map(factory_js_text::js_number_string),
            "timestamp" => {
                let text: Option<&str> = row.try_get(column.as_str()).map_err(db_error)?;
                let Some(zone) = zone else {
                    return Err(AggregateError::MissingDimension);
                };
                match text
                    .map(|text| date::render_group(&date::parse_timestamp_text(text), zone))
                    .transpose()
                {
                    Ok(text) => text.flatten(),
                    Err(ObserverDateError::Domain(_)) => return Ok(Err(DATE_DOMAIN)),
                    Err(ObserverDateError::Zone(_)) => return Ok(Err(DATE_LABEL_UNAVAILABLE)),
                }
            }
            _ => row
                .try_get::<Option<String>, _>(column.as_str())
                .map_err(db_error)?
                .filter(|text| !text.is_empty()),
        };
        dimensions.insert(key.clone(), text.map_or(Value::Null, Value::String));
    }
    let aggregate: Option<f64> = row.try_get("value").map_err(db_error)?;
    Ok(Ok(
        json!({"dimensions": dimensions, "value": aggregate.unwrap_or(0.0)}),
    ))
}

fn respond(status: StatusCode, value: Value) -> (StatusCode, Vec<u8>) {
    let mut body = String::new();
    scarlett_core::contracts::js_json::write_js_value(&value, &mut body);
    (status, body.into_bytes())
}

fn db_error(error: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "feedback",
        source: error,
    }
}
