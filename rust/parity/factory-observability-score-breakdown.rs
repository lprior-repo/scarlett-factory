use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use mastra_om::observe::observer_datetime::{ObserverDateError, js_date_zone};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_hono_query::{pg_array_text, project};
use super::observability_date_input::coerce;
use super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, original_timestamp,
};

#[path = "factory-observability-score-breakdown/date.rs"]
pub mod date;

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const SCORE_SOURCE: &str = "COALESCE(payload->>'scoreSource', payload->>'source')";
const EXECUTION_SOURCE: &str = "COALESCE(payload->>'executionSource', payload->>'source')";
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
const AGGREGATION_ISSUE: &str = "Invalid option: expected one of \"sum\"|\"avg\"|\"min\"|\"max\"|\"count\"|\"count_distinct\"|\"last\"";
const ENTITY_TYPE_ISSUE: &str = "Invalid option: expected one of \"agent\"|\"scorer\"|\"rag_ingestion\"|\"trajectory\"|\"input_processor\"|\"input_step_processor\"|\"output_processor\"|\"output_step_processor\"|\"tool_result_processor\"|\"workflow_step\"|\"tool\"|\"mcp_server\"|\"workflow_run\"|\"memory\"|\"classifier\"";
const UNION_ISSUE: &str = "Invalid input";
const GROUP_BY_MIN_ISSUE: &str = "Too small: expected array to have >=1 items";
const GROUP_BY_INVALID_PREFIX: &str = "Invalid groupBy column(s): ";

const AGGREGATIONS: [&str; 7] = [
    "sum",
    "avg",
    "min",
    "max",
    "count",
    "count_distinct",
    "last",
];
const ENTITY_TYPES: [&str; 15] = [
    "agent",
    "scorer",
    "rag_ingestion",
    "trajectory",
    "input_processor",
    "input_step_processor",
    "output_processor",
    "output_step_processor",
    "tool_result_processor",
    "workflow_step",
    "tool",
    "mcp_server",
    "workflow_run",
    "memory",
    "classifier",
];
const PUSH_EQ_KEYS: [&str; 21] = [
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
];
const FILTER_VALIDATION_KEYS: [(&str, bool); 22] = [
    ("traceId", false),
    ("spanId", false),
    ("entityType", true),
    ("entityName", false),
    ("entityVersionId", false),
    ("parentEntityVersionId", false),
    ("rootEntityVersionId", false),
    ("userId", false),
    ("organizationId", false),
    ("experimentId", false),
    ("serviceName", false),
    ("environment", false),
    ("parentEntityType", true),
    ("parentEntityName", false),
    ("rootEntityType", true),
    ("rootEntityName", false),
    ("resourceId", false),
    ("runId", false),
    ("sessionId", false),
    ("threadId", false),
    ("requestId", false),
    ("executionSource", false),
];
const GROUP_BY_COLUMNS: [&str; 33] = [
    "scoreId",
    "timestamp",
    "scorerId",
    "scorerVersion",
    "scoreSource",
    "score",
    "reason",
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
    "scoreTraceId",
];

pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    local: bool,
) -> Result<(StatusCode, Vec<u8>), AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, value) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok(respond(status, value));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, value)) => return Ok(respond(status, value)),
    };
    apply_query_fallbacks(&mut request, query);
    if !local {
        return Ok(respond(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    let resolved = match resolve_group_by(&request.group_by) {
        Ok(resolved) => resolved,
        Err(message) => {
            return Ok(respond(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": message}),
            ));
        }
    };
    let Ok(_permit) = ADMISSION.try_acquire() else {
        return Ok(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Score breakdown is busy"}),
        ));
    };
    let outcome = tokio::time::timeout(QUERY_DEADLINE, breakdown(pool, &request, &resolved))
        .await
        .map_err(|_| AggregateError::Deadline("score breakdown"))??;
    match outcome {
        FetchOutcome::Early(response) => Ok(response),
        FetchOutcome::Rows(rows) => encode_groups(rows, &resolved),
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

struct Filters {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    start_exclusive: bool,
    end_exclusive: bool,
    eq: Vec<(String, String)>,
    tags: Vec<String>,
    scorer_filter: Option<ScorerFilter>,
    score_source: Option<String>,
    metadata: Option<Value>,
}

enum ScorerFilter {
    Single(String),
    Multiple(Vec<String>),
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
fn resolve_group_by(keys: &[String]) -> Result<Vec<String>, String> {
    let mut resolved = Vec::with_capacity(keys.len());
    for key in keys {
        if !GROUP_BY_COLUMNS.contains(&key.as_str()) {
            return Err(format!("{GROUP_BY_INVALID_PREFIX}{key}"));
        }
        resolved.push(key.clone());
    }
    let mut seen = std::collections::HashSet::with_capacity(resolved.len());
    resolved.retain(|key| seen.insert(key.clone()));
    Ok(resolved)
}

fn validate_filters(
    filters_root: &serde_json::Map<String, Value>,
    issues: &mut Vec<(String, String)>,
) -> Filters {
    let mut filters = Filters {
        start_ms: None,
        end_ms: None,
        start_exclusive: false,
        end_exclusive: false,
        eq: Vec::new(),
        tags: Vec::new(),
        scorer_filter: None,
        score_source: None,
        metadata: None,
    };
    match filters_root.get("timestamp") {
        None => {}
        Some(Value::Object(range)) => {
            filters.start_ms =
                coerce_epoch_ms(range.get("start"), "filters.timestamp.start", issues);
            filters.end_ms = coerce_epoch_ms(range.get("end"), "filters.timestamp.end", issues);
            filters.start_exclusive = boolean_field(
                range,
                "startExclusive",
                "filters.timestamp.startExclusive",
                issues,
            );
            filters.end_exclusive = boolean_field(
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
    match filters_root.get("tags") {
        None => {}
        Some(Value::Array(items)) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    Value::String(tag) => filters.tags.push(tag.clone()),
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
    match filters_root.get("scorerId") {
        None => {}
        Some(Value::String(value)) => {
            filters.scorer_filter = Some(ScorerFilter::Single(value.clone()))
        }
        Some(Value::Array(items)) => {
            let mut ids = Vec::with_capacity(items.len());
            let mut union_failed = false;
            for item in items {
                match item {
                    Value::String(id) => ids.push(id.clone()),
                    _ => {
                        union_failed = true;
                        break;
                    }
                }
            }
            if union_failed {
                issues.push(("filters.scorerId".to_owned(), UNION_ISSUE.to_owned()));
            } else {
                filters.scorer_filter = Some(ScorerFilter::Multiple(ids));
            }
        }
        Some(_) => issues.push(("filters.scorerId".to_owned(), UNION_ISSUE.to_owned())),
    }
    let score_source_raw = match filters_root.get("scoreSource") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push((
                "filters.scoreSource".to_owned(),
                string_issue_message(Some(other)),
            ));
            None
        }
    };
    match filters_root.get("metadata") {
        None | Some(Value::Null) => {}
        Some(Value::Object(metadata)) => {
            if !metadata.is_empty() {
                filters.metadata = Some(Value::Object(metadata.clone()));
            }
        }
        Some(other) => issues.push((
            "filters.metadata".to_owned(),
            format!(
                "Invalid input: expected record, received {}",
                json_type_name(other)
            ),
        )),
    }
    let source_raw = match filters_root.get("source") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push((
                "filters.source".to_owned(),
                string_issue_message(Some(other)),
            ));
            None
        }
    };
    filters.score_source = score_source_raw.or_else(|| source_raw.clone());
    for key in PUSH_EQ_KEYS {
        if let Some((_, value)) = validated
            .iter()
            .find(|(validated_key, _)| *validated_key == key)
        {
            filters.eq.push((key.to_owned(), value.clone()));
        }
    }
    if let Some(resolved) = execution_source.or(source_raw) {
        filters.eq.push(("executionSource".to_owned(), resolved));
    }
    filters
}

fn coerce_epoch_ms(
    value: Option<&Value>,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<i64> {
    let value = value?;
    coerce(value)
        .map_err(|message| issues.push((field.to_owned(), message.to_owned())))
        .ok()
}

fn boolean_field(
    range: &serde_json::Map<String, Value>,
    key: &str,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> bool {
    match range.get(key) {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            issues.push((
                field.to_owned(),
                format!(
                    "Invalid input: expected boolean, received {}",
                    json_type_name(other)
                ),
            ));
            false
        }
    }
}

fn static_member<'a>(members: &'a [&'static str], name: &str) -> Option<&'static str> {
    members.iter().copied().find(|candidate| *candidate == name)
}

fn string_issue(field: &str, value: Option<&Value>) -> (String, String) {
    (field.to_owned(), string_issue_message(value))
}

fn string_issue_message(value: Option<&Value>) -> String {
    let received = value.map(json_type_name).unwrap_or("undefined");
    format!("Invalid input: expected string, received {received}")
}

fn root_issue(type_name: &str) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "root", "message": format!("Invalid input: expected object, received {type_name}")}]}),
    )
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

enum Bind {
    Text(String),
    TextArray(Vec<String>),
    Timestamp(DateTime<Utc>),
    Json(Value),
}

fn aggregation_expression(aggregation: &str) -> &'static str {
    match aggregation {
        "avg" => "AVG(measure)",
        "min" => "MIN(measure)",
        "max" => "MAX(measure)",
        "count" => "COUNT(measure)::double precision",
        "last" => "(array_agg(measure ORDER BY timestamp DESC))[1]",
        _ => "SUM(measure)",
    }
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
        fetch(&mut transaction, request, resolved).await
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
    request: &Validated,
    resolved: &[String],
) -> Result<FetchOutcome, AggregateError> {
    if resolved.iter().any(|key| key == "timestamp") && !iso_date_style(transaction).await? {
        return Ok(FetchOutcome::Early(respond(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": DATE_STYLE_ISSUE}),
        )));
    }
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
    ];
    let mut binds = Vec::new();
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    if let Some(value) = &request.score_source {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
    }
    if let Some(filters) = request.filters.as_ref() {
        if let Some(start_ms) = filters.start_ms {
            let operator = if filters.start_exclusive { ">" } else { ">=" };
            conditions.push(time_bound(&mut binds, operator, start_ms)?);
        }
        if let Some(end_ms) = filters.end_ms {
            let operator = if filters.end_exclusive { "<" } else { "<=" };
            conditions.push(time_bound(&mut binds, operator, end_ms)?);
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
        aggregation_expression(request.aggregation)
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
        };
    }
    let rows = query.fetch_all(transaction).await.map_err(db_error)?;
    Ok(FetchOutcome::Rows(rows))
}

async fn iso_date_style(connection: &mut sqlx::PgConnection) -> Result<bool, AggregateError> {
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
    if let Some(first) = rows.first()
        && first.try_get::<bool, _>("overflow").map_err(db_error)?
    {
        return Ok(respond(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": OVERFLOW_ISSUE}),
        ));
    }
    let zone = resolved
        .iter()
        .any(|key| key == "timestamp")
        .then(|| js_date_zone(None));
    let mut body = String::from("{\"groups\":[");
    for (index, row) in rows.iter().enumerate() {
        let group = match encode_group(row, resolved, zone)? {
            Ok(group) => group,
            Err(error) => {
                return Ok(respond(
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({"error": error}),
                ));
            }
        };
        if index != 0 {
            body.push(',');
        }
        // PostgreSQL strings are literal UTF-8. The JS encoder reserves private-use
        // characters as internal surrogate markers, so only use it for the number.
        body.push_str(r#"{"dimensions":"#);
        body.push_str(&group["dimensions"].to_string());
        body.push_str(r#","value":"#);
        mastra_contracts::js_json::write_js_value(&group["value"], &mut body);
        body.push('}');
        if body.len() > RESPONSE_BYTE_BUDGET - 2 {
            return Ok(respond(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": OVERFLOW_ISSUE}),
            ));
        }
    }
    body.push_str("]}");
    Ok((StatusCode::OK, body.into_bytes()))
}

fn encode_group(
    row: &sqlx::postgres::PgRow,
    resolved: &[String],
    zone: Option<mastra_om::observe::observer_datetime::ObserverZone>,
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
    Ok(Ok(
        json!({"dimensions": dimensions, "value": aggregate.unwrap_or(0.0)}),
    ))
}

fn apply_filters(conditions: &mut Vec<String>, binds: &mut Vec<Bind>, filters: &Filters) {
    for (key, value) in &filters.eq {
        binds.push(Bind::Text(value.clone()));
        if key == "executionSource" {
            conditions.push(format!("{EXECUTION_SOURCE} = ${}::text", binds.len()));
        } else {
            conditions.push(format!("payload->>'{key}' = ${}::text", binds.len()));
        }
    }
    if !filters.tags.is_empty() {
        binds.push(Bind::Json(json!(filters.tags)));
        conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
    }
    match filters.scorer_filter.as_ref() {
        Some(ScorerFilter::Single(value)) => {
            binds.push(Bind::Text(value.clone()));
            conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
        }
        Some(ScorerFilter::Multiple(ids)) if !ids.is_empty() => {
            binds.push(Bind::TextArray(ids.clone()));
            conditions.push(format!(
                "payload->>'scorerId' = ANY(${}::text[])",
                binds.len()
            ));
        }
        _ => {}
    }
    if let Some(score_source) = filters
        .score_source
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        binds.push(Bind::Text(score_source.to_owned()));
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
    }
    if let Some(metadata) = &filters.metadata {
        binds.push(Bind::Json(metadata.clone()));
        conditions.push(format!(
            "NOT EXISTS (SELECT 1 FROM jsonb_each(${}::jsonb) AS filter(key, value) \
             WHERE payload->'metadata'->filter.key IS DISTINCT FROM filter.value)",
            binds.len()
        ));
    }
}

fn time_bound(
    binds: &mut Vec<Bind>,
    operator: &str,
    epoch_ms: i64,
) -> Result<String, AggregateError> {
    binds.push(Bind::Timestamp(original_timestamp(epoch_ms)?));
    Ok(format!(
        "timestamp {operator} ${}::timestamptz",
        binds.len()
    ))
}

fn respond(status: StatusCode, value: Value) -> (StatusCode, Vec<u8>) {
    let mut body = String::new();
    mastra_contracts::js_json::write_js_value(&value, &mut body);
    (status, body.into_bytes())
}

fn db_error(error: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "score",
        source: error,
    }
}
