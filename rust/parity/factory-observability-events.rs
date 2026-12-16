use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

/// Read locally stored observability events. Supported routes are GET collection
/// paths `/api/observability/{metrics,logs,scores,feedback}` and their `/:id`
/// detail forms. Collections support page/perPage, time, trace/span, and resource filters.
/// Only local records with null or `local` user/organization IDs are visible.
pub(super) async fn read(
    client: &PgPool,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), String> {
    let (kind, id) = match path
        .trim_matches('/')
        .split('/')
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["api", "observability", resource] => (kind_for(resource)?, None),
        ["api", "observability", resource, id] => (kind_for(resource)?, Some(*id)),
        ["observability", resource] => (kind_for(resource)?, None),
        ["observability", resource, id] => (kind_for(resource)?, Some(*id)),
        _ => return Ok((StatusCode::NOT_FOUND, json!({"error":"Not found"}))),
    };
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let get = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let per_page = get("perPage")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(10)
        .clamp(1, 500);
    let page = get("page")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let Some(offset) = page.checked_mul(per_page) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid pagination"}),
        ));
    };
    let from = match get("from")
        .map(chrono::DateTime::parse_from_rfc3339)
        .transpose()
    {
        Ok(value) => value.map(|d| d.with_timezone(&chrono::Utc)),
        Err(error) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                json!({"error":format!("invalid from timestamp: {error}")}),
            ));
        }
    };
    let to = match get("to")
        .map(chrono::DateTime::parse_from_rfc3339)
        .transpose()
    {
        Ok(value) => value.map(|d| d.with_timezone(&chrono::Utc)),
        Err(error) => {
            return Ok((
                StatusCode::BAD_REQUEST,
                json!({"error":format!("invalid to timestamp: {error}")}),
            ));
        }
    };
    let time = match super::observability_range::parse("timestamp", get("timestamp")) {
        Ok(range) => range,
        Err(issue) => return Ok((StatusCode::BAD_REQUEST, issue)),
    };
    let mut filters = serde_json::Map::new();
    for key in [
        "traceId",
        "spanId",
        "scorerId",
        "name",
        "level",
        "feedbackType",
        "entityId",
        "entityName",
        "entityType",
        "serviceName",
        "environment",
        "runId",
        "threadId",
        "resourceId",
        "sessionId",
        "reviewStatus",
    ] {
        if let Some(value) = get(key) {
            filters.insert(key.to_owned(), json!(value));
        }
    }
    if let Some(id) = id {
        let record:Option<Value> = sqlx::query_scalar("SELECT payload FROM scarlett_observability_events WHERE kind=$1 AND id=$2 AND COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'")
            .bind(kind).bind(id).fetch_optional(client).await.map_err(|e| e.to_string())?;
        return Ok((StatusCode::OK, detail_response(kind, record)));
    }
    let (count, data): (i64, Value) = sqlx::query_as(
        r#"
        WITH filtered AS (
            SELECT payload, timestamp, id FROM scarlett_observability_events
            WHERE kind=$1 AND COALESCE(payload->>'organizationId','local')='local'
              AND COALESCE(payload->>'userId','local')='local'
              AND ($2::timestamptz IS NULL OR timestamp >= $2)
              AND ($3::timestamptz IS NULL OR timestamp <= $3)
              AND ($4::tstzrange IS NULL OR $4 @> timestamp)
              AND payload @> $5
        ), page AS (
            SELECT payload FROM filtered ORDER BY timestamp DESC, id DESC LIMIT $6 OFFSET $7
        )
        SELECT (SELECT COUNT(*) FROM filtered), COALESCE(jsonb_agg(payload),'[]'::jsonb) FROM page
    "#,
    )
    .bind(kind)
    .bind(from)
    .bind(to)
    .bind(time)
    .bind(Value::Object(filters))
    .bind(per_page)
    .bind(offset)
    .fetch_one(client)
    .await
    .map_err(|e| e.to_string())?;
    let has_more = offset.saturating_add(per_page) < count;
    let key = match kind {
        "metric" => "metrics",
        "log" => "logs",
        "score" => "scores",
        _ => "feedback",
    };
    Ok((
        StatusCode::OK,
        json!({key:data,"pagination":{"page":page,"perPage":per_page,"total":count,"hasMore":has_more}}),
    ))
}

fn detail_response(kind: &str, record: Option<Value>) -> Value {
    let key = match kind {
        "score" => "score",
        "feedback" => "feedback",
        _ => "record",
    };
    json!({key:record.unwrap_or(Value::Null)})
}

fn kind_for(resource: &str) -> Result<&'static str, String> {
    match resource {
        "metrics" => Ok("metric"),
        "logs" => Ok("log"),
        "scores" => Ok("score"),
        "feedback" => Ok("feedback"),
        _ => Err("unsupported observability resource".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_and_detail_paths_map_to_local_kinds() {
        assert_eq!(kind_for("metrics").unwrap(), "metric");
        assert_eq!(kind_for("logs").unwrap(), "log");
        assert_eq!(kind_for("scores").unwrap(), "score");
        assert_eq!(kind_for("feedback").unwrap(), "feedback");
        assert!(kind_for("traces").is_err());
        assert_eq!(detail_response("score", None), json!({"score":null}));
        assert_eq!(detail_response("feedback", None), json!({"feedback":null}));
    }
}
