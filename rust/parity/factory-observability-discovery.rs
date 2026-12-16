//! PostgreSQL-backed discovery endpoints for observability dimensions.
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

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
        "/api/observability/discovery/metric-names" => (
            "SELECT DISTINCT payload->>'name' FROM scarlett_observability_events WHERE kind='metric' AND COALESCE(payload->>'name','') <> '' AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' AND ($1='' OR payload->>'name' LIKE $1 || '%') ORDER BY 1 LIMIT 1000",
            vec![param(query, "prefix").unwrap_or_default()],
        ),
        "/api/observability/discovery/entity-types" => (
            "SELECT DISTINCT \"entityType\" FROM mastra_ai_spans WHERE COALESCE(\"entityType\",'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') ORDER BY 1 LIMIT 1000",
            vec![],
        ),
        "/api/observability/discovery/entity-names" => (
            "SELECT DISTINCT \"entityName\" FROM mastra_ai_spans WHERE COALESCE(\"entityName\",'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') AND ($1='' OR \"entityType\"=$1) ORDER BY 1 LIMIT 1000",
            vec![param(query, "entityType").unwrap_or_default()],
        ),
        "/api/observability/discovery/service-names" => (
            "SELECT DISTINCT \"serviceName\" FROM mastra_ai_spans WHERE COALESCE(\"serviceName\",'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') ORDER BY 1 LIMIT 1000",
            vec![],
        ),
        "/api/observability/discovery/environments" => (
            "SELECT DISTINCT environment FROM mastra_ai_spans WHERE COALESCE(environment,'') <> '' AND (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') ORDER BY 1 LIMIT 1000",
            vec![],
        ),
        "/api/observability/discovery/tags" => (
            "SELECT DISTINCT tag FROM mastra_ai_spans CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(tags)='array' THEN tags ELSE '[]'::jsonb END) tag WHERE (\"organizationId\" IS NULL OR \"organizationId\"='local') AND (\"userId\" IS NULL OR \"userId\"='local') AND ($1='' OR \"entityType\"=$1) ORDER BY 1 LIMIT 1000",
            vec![param(query, "entityType").unwrap_or_default()],
        ),
        "/api/observability/discovery/metric-label-keys" => {
            let Some(metric) = param(query, "metricName") else {
                return Ok((
                    StatusCode::BAD_REQUEST,
                    json!({"error":"metricName is required"}),
                ));
            };
            (
                "SELECT DISTINCT key FROM scarlett_observability_events CROSS JOIN LATERAL jsonb_object_keys(COALESCE(payload->'labels','{}'::jsonb)) key WHERE kind='metric' AND payload->>'name'=$1 AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' ORDER BY 1 LIMIT 1000",
                vec![metric],
            )
        }
        "/api/observability/discovery/metric-label-values" => {
            let (Some(metric), Some(key)) = (param(query, "metricName"), param(query, "labelKey"))
            else {
                return Ok((
                    StatusCode::BAD_REQUEST,
                    json!({"error":"metricName and labelKey are required"}),
                ));
            };
            (
                "SELECT DISTINCT payload->'labels'->>$2 FROM scarlett_observability_events WHERE kind='metric' AND payload->>'name'=$1 AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local' AND COALESCE(payload->'labels'->>$2,'') <> '' ORDER BY 1 LIMIT 1000",
                vec![metric, key],
            )
        }
        _ => return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"}))),
    };
    let values: Vec<String> = match args.len() {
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
    let key = match path {
        "/api/observability/discovery/metric-names"
        | "/api/observability/discovery/entity-names" => "names",
        "/api/observability/discovery/metric-label-keys" => "keys",
        "/api/observability/discovery/metric-label-values" => "values",
        "/api/observability/discovery/entity-types" => "entityTypes",
        "/api/observability/discovery/service-names" => "serviceNames",
        "/api/observability/discovery/environments" => "environments",
        _ => "tags",
    };
    Ok((StatusCode::OK, json!({key: values})))
}

#[cfg(test)]
mod tests {
    use super::param;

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
}
