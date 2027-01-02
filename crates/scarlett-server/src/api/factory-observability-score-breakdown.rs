use axum::http::StatusCode;
use scarlett_runtime::observation::observe::observer_datetime::{ObserverDateError, js_date_zone};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_hono_query::{pg_array_text, project};
use super::observability_analytics::{
    AGGREGATION_ISSUE, AGGREGATIONS, GROUP_BY_TOO_SMALL,
    SCORE_GROUP_BY_COLUMNS as GROUP_BY_COLUMNS, encode, encode_breakdown_groups, json_type_name,
    root_issue, static_member, string_issue, string_issue_message,
};
use super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, finite_or_null,
};
use super::observability_scope::ObservabilityScope;
use super::observability_score_filters::{
    Bind, EXECUTION_SOURCE_PROJECTION as EXECUTION_SOURCE, Filters,
    SCORE_SOURCE_PROJECTION as SCORE_SOURCE, apply_filters, time_bound, validate_filters,
};

#[path = "factory-observability-score-breakdown/date.rs"]
pub mod date;

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;
// PostgreSQL rejects a float cast when a nonzero JSON number rounds to zero.
// Match JS underflow, and omit overflow without losing the other groups.
const MEASURE: &str = "CASE WHEN jsonb_typeof(payload->'score') = 'number' THEN
    CASE WHEN pg_input_is_valid(payload->>'score', 'double precision')
         THEN (payload->>'score')::double precision
         WHEN abs((payload->'score')::numeric) < 1 THEN 0::double precision END END";
const TABLE: &str = "scarlett_observability_events";
const MAX_GROUPS: usize = 1024;
const RAW_DIMENSION_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const RESPONSE_BYTE_BUDGET: usize = 2 * 1024 * 1024;
const OVERFLOW_ISSUE: &str = "Score breakdown result exceeds native limit";
const DATE_STYLE_ISSUE: &str = "Score breakdown timestamp rendering requires ISO DateStyle";
const DATE_DOMAIN: &str = "Score breakdown date is outside the supported range";
const DATE_LABEL_UNAVAILABLE: &str =
    "Score breakdown date label is not available in the process time zone";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";

pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Vec<u8>)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, value) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            respond(status, value),
        ));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, value)) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                respond(status, value),
            ));
        }
    };
    apply_query_fallbacks(&mut request, query);
    let Some(scope) = scope else {
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            respond(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error": DOMAIN_UNAVAILABLE}),
            ),
        ));
    };
    let resolved = match super::observability_feedback_breakdown::resolve_group_by(
        &request.group_by,
        &GROUP_BY_COLUMNS,
    ) {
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
                json!({"error":"Score breakdown is busy"}),
            ),
        ));
    };
    let outcome = tokio::time::timeout_at(deadline, breakdown(pool, scope, &request, &resolved))
        .await
        .map_err(|_| AggregateError::Deadline("score breakdown"))??;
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

fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    let mut projection = project(query, &["scoreSource"]);
    if request.score_source.is_none() {
        request.score_source = projection.shift_remove("scoreSource").and_then(|values| {
            if values.len() == 1 {
                values.into_iter().next()
            } else {
                Some(pg_array_text(&values))
            }
        });
    }
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    group_by: Vec<String>,
    aggregation: &'static str,
    filters: Option<Filters>,
}

fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let scorer_id = match root.get("scorerId") {
        Some(Value::String(value)) => value.clone(),
        other => {
            issues.push(string_issue("scorerId", other));
            String::new()
        }
    };
    let score_source = match root.get("scoreSource") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        other => {
            issues.push(string_issue("scoreSource", other));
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
                issues.push(("groupBy".to_owned(), GROUP_BY_TOO_SMALL.to_owned()));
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
        Some(Value::Object(filters_root)) => Some(validate_filters(filters_root, &mut issues)),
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
        scorer_id,
        score_source,
        group_by,
        aggregation,
        filters,
    })
}

fn dimension_expression(key: &str) -> String {
    match key {
        "score" => "measure".to_owned(),
        "timestamp" => "\"timestamp\"::text".to_owned(),
        "scoreSource" => SCORE_SOURCE.to_owned(),
        "executionSource" => EXECUTION_SOURCE.to_owned(),
        _ => {
            format!("payload->>'{key}'")
        }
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
                tracing::warn!(%finalize_error, "Score breakdown transaction did not close cleanly");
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
        && !super::observability_feedback_breakdown::iso_date_style(transaction, db_error).await?
    {
        return Ok(FetchOutcome::Early(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": DATE_STYLE_ISSUE}),
        )));
    }
    let mut conditions: Vec<String> = vec!["kind='score'".to_owned(), scope.event_predicate("")];
    let mut binds = Vec::new();
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    if let Some(value) = &request.score_source {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
    }
    if let Some(filters) = request.filters.as_ref() {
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
        if !matches!(key.as_str(), "score" | "timestamp") {
            raw_bytes.push_str(&format!(
                " + COALESCE(octet_length(group_by_{index}), 0)::bigint"
            ));
        }
    }
    let grouped = format!(
        "SELECT {selection}, {} AS \"value\" \
         FROM (SELECT payload, timestamp, {MEASURE} AS measure FROM {TABLE} WHERE {where_clause}) AS samples WHERE measure IS NOT NULL \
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
        |group, body| {
            body.push_str(r#"{"dimensions":"#);
            body.push_str(&group["dimensions"].to_string());
            body.push_str(r#","value":"#);
            scarlett_core::contracts::js_json::write_js_value(&group["value"], body);
            body.push('}');
        },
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
            "score" => row
                .try_get::<Option<f64>, _>(column.as_str())
                .map_err(db_error)?
                .map(super::factory_js_text::js_number_string),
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
    Ok(Ok(json!({
        "dimensions": dimensions,
        "value": finite_or_null(Some(aggregate.unwrap_or(0.0))),
    })))
}

fn respond(status: StatusCode, value: Value) -> (StatusCode, Vec<u8>) {
    (status, encode(&value).into_bytes())
}

fn db_error(error: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "score",
        source: error,
    }
}
