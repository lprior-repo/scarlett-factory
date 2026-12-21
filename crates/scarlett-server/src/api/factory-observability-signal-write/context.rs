use super::*;

const MAX_CONTEXT_DEPTH: i64 = 4_096;
const CONTEXT_SQL: &str = "WITH RECURSIVE root AS MATERIALIZED (
    SELECT s.* FROM scarlett_ai_spans s
    WHERE s.\"traceId\"=$1 AND s.\"parentSpanId\" IS NULL
      AND (s.\"organizationId\" IS NULL OR s.\"organizationId\"='local')
      AND (s.\"userId\" IS NULL OR s.\"userId\"='local')
    ORDER BY s.\"endedAt\" DESC NULLS LAST, s.\"spanId\" DESC LIMIT 1
), target AS MATERIALIZED (
    SELECT s.* FROM scarlett_ai_spans s
    WHERE s.\"traceId\"=$1 AND (($2::text IS NOT NULL AND s.\"spanId\"=$2) OR ($2::text IS NULL AND s.\"spanId\"=(SELECT \"spanId\" FROM root)))
      AND (s.\"organizationId\" IS NULL OR s.\"organizationId\"='local')
      AND (s.\"userId\" IS NULL OR s.\"userId\"='local')
    LIMIT 1
), lineage AS (
    SELECT target.*, 0::bigint AS depth FROM target
    UNION ALL
    SELECT parent.*, lineage.depth + 1 FROM lineage
    JOIN scarlett_ai_spans parent ON parent.\"traceId\"=lineage.\"traceId\" AND parent.\"spanId\"=lineage.\"parentSpanId\"
    WHERE lineage.depth < $3
      AND (parent.\"organizationId\" IS NULL OR parent.\"organizationId\"='local')
      AND (parent.\"userId\" IS NULL OR parent.\"userId\"='local')
)
SELECT 'root'::text AS role, to_jsonb(root) AS span FROM root
UNION ALL SELECT 'target', to_jsonb(target) FROM target
UNION ALL SELECT 'lineage', to_jsonb(lineage) FROM lineage";

pub(super) async fn resolve(
    pool: &PgPool,
    mut signal: Signal,
) -> Result<Result<Signal, (StatusCode, Value)>, String> {
    let rows = sqlx::query_as::<_, (String, Value)>(CONTEXT_SQL)
        .bind(&signal.trace_id)
        .bind(signal.span_id.as_deref())
        .bind(MAX_CONTEXT_DEPTH)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("signal context lookup failed: {error}"))?;
    let mut root = None;
    let mut target = None;
    let mut lineage = Vec::new();
    for (role, span) in rows {
        match role.as_str() {
            "root" => root = Some(span),
            "target" => target = Some(span),
            "lineage" => lineage.push(span),
            _ => return Err("invalid signal context result".to_owned()),
        }
    }
    let Some(_root) = root else {
        return Ok(Err(trace_not_found()));
    };
    let Some(target) = target else {
        return Ok(Err(span_not_found()));
    };
    let Some((selected_root, parent)) = select_lineage(&target, &lineage) else {
        return Ok(Err(trace_not_found()));
    };
    let input_metadata = signal
        .payload
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let payload = signal
        .payload
        .as_object_mut()
        .ok_or_else(|| "invalid signal payload".to_owned())?;
    for key in CONTEXT_FIELDS {
        payload.insert((*key).to_owned(), Value::Null);
    }
    for key in CONTEXT_FIELDS {
        if let Some(value) = target.get(*key) {
            let mapped = if *key == "executionSource" {
                target.get("source").unwrap_or(value)
            } else {
                value
            };
            payload.insert((*key).to_owned(), mapped.clone());
        }
    }
    for key in [
        "tags",
        "rootEntityType",
        "rootEntityId",
        "rootEntityName",
        "rootEntityVersionId",
    ] {
        payload.insert(
            (*key).to_owned(),
            selected_root.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    for (destination, parent_field, target_field) in [
        ("parentEntityType", "entityType", "parentEntityType"),
        ("parentEntityId", "entityId", "parentEntityId"),
        ("parentEntityName", "entityName", "parentEntityName"),
        (
            "parentEntityVersionId",
            "entityVersionId",
            "parentEntityVersionId",
        ),
    ] {
        let value = parent
            .and_then(|span| span.get(parent_field))
            .or_else(|| target.get(target_field));
        payload.insert(
            destination.to_owned(),
            value.cloned().unwrap_or(Value::Null),
        );
    }
    payload.insert(
        "organizationId".to_owned(),
        target
            .get("organizationId")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| json!("local")),
    );
    payload.insert(
        "userId".to_owned(),
        target
            .get("userId")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| json!("local")),
    );
    payload.insert(
        "resourceId".to_owned(),
        target.get("resourceId").cloned().unwrap_or(Value::Null),
    );
    payload.insert(
        "executionSource".to_owned(),
        target.get("source").cloned().unwrap_or(Value::Null),
    );
    let span_metadata = target
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut metadata = span_metadata;
    metadata.extend(input_metadata);
    payload.insert("metadata".to_owned(), Value::Object(metadata));
    signal.span_id = target
        .get("spanId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Ok(signal))
}

fn select_lineage<'a>(
    target: &'a Value,
    lineage: &'a [Value],
) -> Option<(&'a Value, Option<&'a Value>)> {
    let by_id = lineage
        .iter()
        .filter_map(|span| Some((span.get("spanId")?.as_str()?, span)))
        .collect::<std::collections::HashMap<_, _>>();
    let mut current = target;
    let mut remaining = lineage.len();
    while let Some(parent_id) = current.get("parentSpanId").and_then(Value::as_str) {
        if remaining == 0 {
            return None;
        }
        remaining -= 1;
        current = *by_id.get(parent_id)?;
    }
    let parent = target
        .get("parentSpanId")
        .and_then(Value::as_str)
        .and_then(|id| by_id.get(id).copied());
    Some((current, parent))
}

fn trace_not_found() -> (StatusCode, Value) {
    (
        StatusCode::NOT_FOUND,
        json!({"success":false,"code":"TRACE_NOT_FOUND","error":"Trace not found"}),
    )
}

fn span_not_found() -> (StatusCode, Value) {
    (
        StatusCode::NOT_FOUND,
        json!({"success":false,"code":"SPAN_NOT_FOUND","error":"Span not found"}),
    )
}
