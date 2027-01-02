//! PostgreSQL-backed discovery endpoints for observability dimensions.
use axum::http::StatusCode;
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

const INVALID_QUERY: &str = "Invalid query parameters";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const STRING_MISSING: &str = "Invalid input: expected string, received undefined";
const STRING_ARRAY: &str = "Invalid input: expected string, received array";
const NUMBER_NAN: &str = "Invalid input: expected number, received NaN";
const NUMBER_INFINITY: &str = "Invalid input: expected number, received Infinity";
const NUMBER_NEG_INFINITY: &str = "Invalid input: expected number, received -Infinity";
const NUMBER_NOT_INT: &str = "Invalid input: expected int, received number";
const NUMBER_TOO_BIG: &str = "Too big: expected int to be <=9007199254740991";
const NUMBER_TOO_SMALL_INT: &str = "Too small: expected int to be >=-9007199254740991";
const NUMBER_TOO_SMALL_ONE: &str = "Too small: expected number to be >=1";
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
const SET_LOCAL_STATEMENT_TIMEOUT: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";
const MAX_RESPONSE_ITEMS: usize = 100_000;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const BUDGET_EXCEEDED: &str = "Metric discovery response exceeded budget";
const METRIC_NAMES_SQL: &str = "SELECT DISTINCT payload->>'name' FROM scarlett_observability_events WHERE kind='metric' AND COALESCE(payload->>'name','') <> '' AND timestamp >= now() - INTERVAL '2592000 seconds' AND ($1='' OR left(payload->>'name', length($1)) = $1) AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1";
const METRIC_LABEL_KEYS_SQL: &str = "SELECT DISTINCT key FROM scarlett_observability_events CROSS JOIN LATERAL jsonb_object_keys(CASE WHEN jsonb_typeof(payload->'labels')='object' THEN payload->'labels' ELSE '{}'::jsonb END) key WHERE kind='metric' AND payload->>'name'=$1 AND timestamp >= now() - INTERVAL '2592000 seconds' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1";
const METRIC_LABEL_VALUES_SQL: &str = "SELECT DISTINCT payload->'labels'->>$2 FROM scarlett_observability_events WHERE kind='metric' AND payload->>'name'=$1 AND payload->'labels' ? $2 AND COALESCE(payload->'labels'->>$2,'') <> '' AND timestamp >= now() - INTERVAL '2592000 seconds' AND ($3='' OR left(payload->'labels'->>$2, length($3)) = $3) AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1";

#[derive(Clone, Copy, PartialEq, Eq)]
enum MetricRoute {
    Names,
    LabelKeys,
    LabelValues,
}

impl MetricRoute {
    fn from_path(path: &str) -> Option<Self> {
        match path {
            "/api/observability/discovery/metric-names" => Some(Self::Names),
            "/api/observability/discovery/metric-label-keys" => Some(Self::LabelKeys),
            "/api/observability/discovery/metric-label-values" => Some(Self::LabelValues),
            _ => None,
        }
    }

    fn response_key(self) -> &'static str {
        match self {
            Self::Names => "names",
            Self::LabelKeys => "keys",
            Self::LabelValues => "values",
        }
    }

    fn query_keys(self) -> &'static [&'static str] {
        match self {
            Self::Names => &["prefix", "limit"],
            Self::LabelKeys => &["metricName"],
            Self::LabelValues => &["metricName", "labelKey", "prefix", "limit"],
        }
    }
}

#[derive(Default, PartialEq, Debug)]
struct MetricParams {
    metric: Option<String>,
    label_key: Option<String>,
    prefix: Option<String>,
    limit: Option<i64>,
}

pub(super) fn is_metric_discovery(path: &str) -> bool {
    MetricRoute::from_path(path).is_some()
}

pub(super) async fn read_metric(
    client: Option<&PgPool>,
    path: &str,
    query: Option<&str>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, String> {
    let Some(route) = MetricRoute::from_path(path) else {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_FOUND,
            json!({"error": "Not found"}),
        )));
    };
    let params = match validate_metric(route, query) {
        Ok(params) => params,
        Err(response) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                response,
            ));
        }
    };
    let Some(client) = client else {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        )));
    };
    let Ok((_permit, deadline)) = super::observability_analytics::wait_for_admission(
        &super::observability_analytics::OBSERVABILITY_ADMISSION,
        QUERY_DEADLINE,
    )
    .await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Metric discovery is busy"}),
        )));
    };
    let values = match tokio::time::timeout_at(deadline, query_metric(client, route, &params)).await
    {
        Err(_) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete((
                StatusCode::GATEWAY_TIMEOUT,
                json!({"error":"Metric discovery timed out"}),
            )));
        }
        Ok(Err(QueryFailure::BudgetExceeded)) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": BUDGET_EXCEEDED}),
            )));
        }
        Ok(Err(QueryFailure::Db(error))) => return Err(error),
        Ok(Ok(values)) => values,
    };
    Ok(super::observability_analytics::AdmissionReply::Complete((
        StatusCode::OK,
        json!({route.response_key(): values}),
    )))
}

fn validate_metric(
    route: MetricRoute,
    query: Option<&str>,
) -> Result<MetricParams, (StatusCode, Value)> {
    let params = super::factory_hono_query::project(query, route.query_keys());
    let mut issues: Vec<(&str, &'static str)> = Vec::new();
    let metric = if matches!(route, MetricRoute::LabelKeys | MetricRoute::LabelValues) {
        required_string(&params, "metricName", &mut issues)
    } else {
        None
    };
    let label_key = match route {
        MetricRoute::LabelValues => required_string(&params, "labelKey", &mut issues),
        MetricRoute::Names | MetricRoute::LabelKeys => None,
    };
    let prefix = optional_string(&params, "prefix", &mut issues);
    let limit = match route {
        MetricRoute::LabelKeys => None,
        MetricRoute::Names | MetricRoute::LabelValues => optional_limit(&params, &mut issues),
    };
    if issues.is_empty() {
        Ok(MetricParams {
            metric,
            label_key,
            prefix,
            limit,
        })
    } else {
        Err((StatusCode::BAD_REQUEST, issues_body(&issues)))
    }
}

fn required_string(
    params: &IndexMapOf,
    name: &'static str,
    issues: &mut Vec<(&str, &'static str)>,
) -> Option<String> {
    match params.get(name) {
        None => {
            issues.push((name, STRING_MISSING));
            None
        }
        Some(values) if values.len() == 1 => values.first().cloned(),
        Some(_) => {
            issues.push((name, STRING_ARRAY));
            None
        }
    }
}

fn optional_string(
    params: &IndexMapOf,
    name: &'static str,
    issues: &mut Vec<(&str, &'static str)>,
) -> Option<String> {
    match params.get(name) {
        None => None,
        Some(values) if values.len() == 1 => values.first().cloned(),
        Some(_) => {
            issues.push((name, STRING_ARRAY));
            None
        }
    }
}

fn optional_limit(params: &IndexMapOf, issues: &mut Vec<(&str, &'static str)>) -> Option<i64> {
    match params.get("limit") {
        None => None,
        Some(values) if values.len() == 1 => {
            let raw = values.first().map_or("", |value| value.as_str());
            match parse_limit(raw) {
                Ok(limit) => Some(limit),
                Err(messages) => {
                    issues.extend(messages.into_iter().map(|message| ("limit", message)));
                    None
                }
            }
        }
        Some(_) => {
            issues.push(("limit", NUMBER_NAN));
            None
        }
    }
}

fn parse_limit(raw: &str) -> Result<i64, Vec<&'static str>> {
    let number = super::factory_js_text::js_number(Some(raw));
    if number.is_nan() {
        return Err(vec![NUMBER_NAN]);
    }
    if number == f64::INFINITY {
        return Err(vec![NUMBER_INFINITY]);
    }
    if number == f64::NEG_INFINITY {
        return Err(vec![NUMBER_NEG_INFINITY]);
    }
    if number.fract() != 0.0 {
        return Err(vec![NUMBER_NOT_INT]);
    }
    if number > MAX_SAFE_INTEGER {
        return Err(vec![NUMBER_TOO_BIG]);
    }
    if number < -MAX_SAFE_INTEGER {
        return Err(vec![NUMBER_TOO_SMALL_INT, NUMBER_TOO_SMALL_ONE]);
    }
    if number < 1.0 {
        return Err(vec![NUMBER_TOO_SMALL_ONE]);
    }
    Ok(number as i64)
}

fn issues_body(issues: &[(&str, &'static str)]) -> Value {
    json!({"error": INVALID_QUERY, "issues": issues.iter().map(|(field, message)| json!({"field": field, "message": message})).collect::<Vec<_>>()})
}

#[derive(Debug)]
enum QueryFailure {
    Db(String),
    BudgetExceeded,
}

/// Landed score-aggregate shape (factory-observability-score-aggregate.rs:621-659):
/// acquire, close_on_drop BEFORE begin_with("BEGIN READ ONLY"), confirmed rollback,
/// return_to_pool only on success. A deadline drop between PostgreSQL's BEGIN and
/// ReadyForQuery leaves depth 0, so the close mark closes the socket instead of
/// rejoining the pool with an open transaction. Scope predicates live in the SQL
/// itself, so no limit/timeout path can bypass them.
async fn query_metric(
    client: &PgPool,
    route: MetricRoute,
    params: &MetricParams,
) -> Result<Vec<String>, QueryFailure> {
    let mut connection = client
        .acquire()
        .await
        .map_err(|error| QueryFailure::Db(error.to_string()))?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(|error| QueryFailure::Db(error.to_string()))?;
    let result = async {
        sqlx::query(SET_LOCAL_STATEMENT_TIMEOUT)
            .execute(&mut *transaction)
            .await
            .map_err(|error| QueryFailure::Db(error.to_string()))?;
        fetch_metric(&mut transaction, route, params).await
    }
    .await;
    let finalized = transaction
        .rollback()
        .await
        .map_err(|error| QueryFailure::Db(error.to_string()));
    match result {
        Ok(values) => {
            finalized?;
            connection.return_to_pool().await;
            Ok(values)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(error = ?finalize_error, "Metric discovery transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

/// Streams rows under an explicit item/byte budget independent of any SQL limit:
/// absent limit keeps every row (pinned behavior), overflow fails loudly instead of
/// truncating. Budget checks run per row as the stream is consumed.
async fn fetch_metric(
    transaction: &mut sqlx::PgConnection,
    route: MetricRoute,
    params: &MetricParams,
) -> Result<Vec<String>, QueryFailure> {
    let prefix = params.prefix.as_deref().unwrap_or("");
    let metric = params.metric.as_deref().unwrap_or("");
    let label_key = params.label_key.as_deref().unwrap_or("");
    let names_sql = metric_names_sql(params.limit);
    let values_sql = metric_label_values_sql(params.limit);
    let query = match route {
        MetricRoute::Names => {
            let mut query = sqlx::query(&names_sql);
            query = query.bind(prefix);
            if let Some(limit) = params.limit {
                query = query.bind(limit);
            }
            query
        }
        MetricRoute::LabelKeys => sqlx::query(METRIC_LABEL_KEYS_SQL).bind(metric),
        MetricRoute::LabelValues => {
            let mut query = sqlx::query(&values_sql);
            query = query.bind(metric);
            query = query.bind(label_key);
            query = query.bind(prefix);
            if let Some(limit) = params.limit {
                query = query.bind(limit);
            }
            query
        }
    };
    let mut stream = query.fetch(&mut *transaction);
    let mut values: Vec<String> = Vec::new();
    // JSON envelope: braces, quoted key, colon and brackets.
    let mut bytes = route.response_key().len() + 7;
    while let Some(row) = stream
        .try_next()
        .await
        .map_err(|error| QueryFailure::Db(error.to_string()))?
    {
        let value: String = row
            .try_get(0)
            .map_err(|error| QueryFailure::Db(error.to_string()))?;
        bytes =
            bytes.saturating_add(encoded_string_bytes(&value) + usize::from(!values.is_empty()));
        if values.len() >= MAX_RESPONSE_ITEMS || bytes > MAX_RESPONSE_BYTES {
            return Err(QueryFailure::BudgetExceeded);
        }
        values.push(value);
    }
    Ok(values)
}

fn encoded_string_bytes(value: &str) -> usize {
    value.bytes().fold(2, |len, byte| {
        len + match byte {
            b'"' | b'\\' | b'\x08' | b'\t' | b'\n' | b'\x0c' | b'\r' => 2,
            0..=0x1f => 6,
            _ => 1,
        }
    })
}

/// Pinned pg getMetricNames slices only `if (args.limit)` (index.js:18746);
/// absent limit keeps every row, so LIMIT is appended only when validated.
fn metric_names_sql(limit: Option<i64>) -> String {
    match limit {
        Some(_) => format!("{METRIC_NAMES_SQL} LIMIT $2"),
        None => METRIC_NAMES_SQL.to_owned(),
    }
}

fn metric_label_values_sql(limit: Option<i64>) -> String {
    match limit {
        Some(_) => format!("{METRIC_LABEL_VALUES_SQL} LIMIT $4"),
        None => METRIC_LABEL_VALUES_SQL.to_owned(),
    }
}

type IndexMapOf = indexmap::IndexMap<&'static str, Vec<String>>;

fn param(query: &str, name: &str) -> Option<String> {
    url::form_urlencoded::parse(query.as_bytes())
        .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
}

pub(super) async fn read(
    client: &PgPool,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), String> {
    let (sql, args): (&str, Vec<String>) = match path {
        "/api/observability/discovery/entity-types" => (
            "SELECT DISTINCT \"entityType\" FROM scarlett_ai_spans WHERE COALESCE(\"entityType\",'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') ORDER BY 1 LIMIT 1000",
            vec![],
        ),
        "/api/observability/discovery/entity-names" => (
            "SELECT DISTINCT \"entityName\" FROM scarlett_ai_spans WHERE COALESCE(\"entityName\",'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') AND ($1='' OR \"entityType\"=$1) ORDER BY 1 LIMIT 1000",
            vec![param(query, "entityType").unwrap_or_default()],
        ),
        "/api/observability/discovery/service-names" => (
            "SELECT DISTINCT \"serviceName\" FROM scarlett_ai_spans WHERE COALESCE(\"serviceName\",'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') ORDER BY 1 LIMIT 1000",
            vec![],
        ),
        "/api/observability/discovery/environments" => (
            "SELECT DISTINCT environment FROM scarlett_ai_spans WHERE COALESCE(environment,'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') ORDER BY 1 LIMIT 1000",
            vec![],
        ),
        "/api/observability/discovery/tags" => (
            "SELECT DISTINCT tag FROM scarlett_ai_spans CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(tags)='array' THEN tags ELSE '[]'::jsonb END) tag WHERE (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') AND ($1='' OR \"entityType\"=$1) ORDER BY 1 LIMIT 1000",
            vec![param(query, "entityType").unwrap_or_default()],
        ),
        _ => return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"}))),
    };
    let mut values: Vec<String> = match args.len() {
        0 => sqlx::query_scalar(sql).fetch_all(client).await,
        1 => {
            sqlx::query_scalar(sql)
                .bind(&args[0])
                .fetch_all(client)
                .await
        }
        _ => {
            sqlx::query_scalar(sql)
                .bind(&args[0])
                .bind(&args[1])
                .fetch_all(client)
                .await
        }
    }
    .map_err(|e| e.to_string())?;
    let mut extra: Vec<String> = match path {
        "/api/observability/discovery/entity-types" => sqlx::query_scalar("SELECT DISTINCT payload->>'entityType' FROM scarlett_observability_events WHERE COALESCE(payload->>'entityType','') <> '' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1").fetch_all(client).await,
        "/api/observability/discovery/entity-names" => sqlx::query_scalar("SELECT DISTINCT payload->>'entityName' FROM scarlett_observability_events WHERE COALESCE(payload->>'entityName','') <> '' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' AND ($1='' OR payload->>'entityType'=$1) ORDER BY 1").bind(&args[0]).fetch_all(client).await,
        "/api/observability/discovery/service-names" => sqlx::query_scalar("SELECT DISTINCT payload->>'serviceName' FROM scarlett_observability_events WHERE COALESCE(payload->>'serviceName','') <> '' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1").fetch_all(client).await,
        "/api/observability/discovery/environments" => sqlx::query_scalar("SELECT DISTINCT payload->>'environment' FROM scarlett_observability_events WHERE COALESCE(payload->>'environment','') <> '' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1").fetch_all(client).await,
        _ => sqlx::query_scalar("SELECT DISTINCT payload->>'tags' FROM scarlett_observability_events WHERE COALESCE(payload->>'tags','') <> '' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1").fetch_all(client).await,
    }
    .map_err(|e| e.to_string())?;
    values.append(&mut extra);
    values.sort();
    values.dedup();
    let key = match path {
        "/api/observability/discovery/entity-names" => "names",
        "/api/observability/discovery/entity-types" => "entityTypes",
        "/api/observability/discovery/service-names" => "serviceNames",
        "/api/observability/discovery/environments" => "environments",
        _ => "tags",
    };
    Ok((StatusCode::OK, json!({key: values})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_discovery_query_parameters() {
        assert_eq!(
            param("prefix=foo+bar&limit=10", "prefix").as_deref(),
            Some("foo bar")
        );
        assert_eq!(
            param("entityType=agent", "entityType").as_deref(),
            Some("agent")
        );
        assert_eq!(
            param("prefix=hello%20world", "prefix").as_deref(),
            Some("hello world")
        );
        assert_eq!(param("labelKey=team", "missing"), None);
    }

    #[test]
    fn identifies_only_metric_discovery_paths() {
        assert!(is_metric_discovery(
            "/api/observability/discovery/metric-names"
        ));
        assert!(is_metric_discovery(
            "/api/observability/discovery/metric-label-keys"
        ));
        assert!(is_metric_discovery(
            "/api/observability/discovery/metric-label-values"
        ));
        assert!(!is_metric_discovery("/api/observability/discovery/tags"));
        assert!(!is_metric_discovery("/api/observability/traces"));
    }

    #[test]
    fn label_keys_requires_metric_name() {
        assert_eq!(
            validate_metric(MetricRoute::LabelKeys, None),
            Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"metricName","message":"Invalid input: expected string, received undefined"}]})
            ))
        );
    }

    #[test]
    fn label_values_reports_missing_params_in_schema_order() {
        assert_eq!(
            validate_metric(MetricRoute::LabelValues, Some("")),
            Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"metricName","message":"Invalid input: expected string, received undefined"},{"field":"labelKey","message":"Invalid input: expected string, received undefined"}]})
            ))
        );
    }

    #[test]
    fn limit_uses_zod_coercion_rules() {
        assert_eq!(
            validate_metric(MetricRoute::Names, Some("limit=10")),
            Ok(MetricParams {
                metric: None,
                label_key: None,
                prefix: None,
                limit: Some(10)
            })
        );
        assert_eq!(
            validate_metric(MetricRoute::Names, Some("limit=0")),
            Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"limit","message":"Too small: expected number to be >=1"}]})
            ))
        );
        assert_eq!(
            validate_metric(MetricRoute::Names, Some("limit=abc")),
            Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"limit","message":"Invalid input: expected number, received NaN"}]})
            ))
        );
        assert_eq!(
            validate_metric(MetricRoute::Names, Some("limit=1.5")),
            Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"limit","message":"Invalid input: expected int, received number"}]})
            ))
        );
    }

    #[test]
    fn repeated_required_param_reports_array_issue() {
        assert_eq!(
            validate_metric(
                MetricRoute::LabelValues,
                Some("metricName=cpu&metricName=mem&labelKey=team")
            ),
            Err((
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{"field":"metricName","message":"Invalid input: expected string, received array"}]})
            ))
        );
    }

    #[test]
    fn limit_absent_leaves_sql_uncapped() {
        assert!(!metric_names_sql(None).contains("LIMIT"));
        assert!(metric_names_sql(Some(10)).ends_with("LIMIT $2"));
        assert!(!metric_label_values_sql(None).contains("LIMIT"));
        assert!(metric_label_values_sql(Some(5)).ends_with("LIMIT $4"));
        assert!(!METRIC_LABEL_KEYS_SQL.contains("LIMIT"));
    }
}
