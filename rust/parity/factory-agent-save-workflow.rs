use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{factory_mastra_api_stored_extra, native_json};

const FIELDS: [&str; 9] = [
    "id",
    "description",
    "metadata",
    "inputSchema",
    "outputSchema",
    "stateSchema",
    "requestContextSchema",
    "graph",
    "schedule",
];

pub(super) async fn execute(
    data: &Value,
    pool: &PgPool,
    readiness: &factory_mastra_api_stored_extra::Readiness,
    headers: &HeaderMap,
) -> Response {
    let Some(definition) = data.as_object() else {
        return invalid("root", "Invalid input: expected object", headers);
    };
    if let Some(key) = definition
        .keys()
        .find(|key| !FIELDS.contains(&key.as_str()))
    {
        return invalid(key, "Unrecognized key", headers);
    }
    let Some(id) = definition
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return invalid("id", "Workflow id must be a non-empty string", headers);
    };
    if definition
        .get("description")
        .is_some_and(|value| !value.is_string())
    {
        return invalid("description", "Expected string", headers);
    }
    if definition
        .get("metadata")
        .is_some_and(|value| !value.is_object())
    {
        return invalid("metadata", "Expected object", headers);
    }
    for field in ["inputSchema", "outputSchema"] {
        if !definition.get(field).is_some_and(Value::is_object) {
            return invalid(field, "Expected JSON Schema object", headers);
        }
    }
    for field in ["stateSchema", "requestContextSchema"] {
        if definition
            .get(field)
            .is_some_and(|value| !value.is_object())
        {
            return invalid(field, "Expected JSON Schema object", headers);
        }
    }
    let Some(graph) = definition.get("graph").and_then(Value::as_array) else {
        return invalid("graph", "Expected array", headers);
    };
    let issues = mastra_contracts::workflow_structure::validate_workflow_structure(id, graph);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid workflow definition", "issues": issues}),
            headers,
        );
    }
    if definition.get("schedule").is_some_and(|value| {
        !value.is_object()
            && !value
                .as_array()
                .is_some_and(|schedules| schedules.iter().all(Value::is_object))
    }) {
        return invalid(
            "schedule",
            "Expected schedule object or array of objects",
            headers,
        );
    }

    factory_mastra_api_stored_extra::save_workflow_definition(pool, readiness, data, headers).await
}

fn invalid(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid workflow definition",
            "issues": [{"field": field, "message": message}]
        }),
        headers,
    )
}
