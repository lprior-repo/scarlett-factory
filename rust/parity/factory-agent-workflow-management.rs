use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{ProjectReads, factory_mastra_api_stored_extra, native_json};

pub(super) async fn execute(
    storage: &ProjectReads,
    readiness: &factory_mastra_api_stored_extra::Readiness,
    tool_id: &str,
    data: &Value,
    headers: &HeaderMap,
) -> Response {
    if factory_mastra_api_stored_extra::ensure_tables(&storage.pool, readiness)
        .await
        .is_err()
    {
        return internal_error(headers);
    }
    match tool_id {
        "list-workflows" => list_workflows(storage, headers).await,
        "get-workflow" => get_workflow(storage, data, headers).await,
        "delete-workflow" => delete_workflow(storage, readiness, data, headers).await,
        _ => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Tool not found"}),
            headers,
        ),
    }
}

async fn list_workflows(storage: &ProjectReads, headers: &HeaderMap) -> Response {
    let workflows =
        match crate::units::factory_workflow_live_catalog::list_active(&storage.pool).await {
            Ok(workflows) => workflows,
            Err(_) => return internal_error(headers),
        };
    let items = workflows.iter().try_fold(
        Vec::with_capacity(workflows.len()),
        |mut items, workflow| {
            let id = workflow.get("id").and_then(Value::as_str).ok_or(())?;
            let status = workflow.get("status").and_then(Value::as_str).ok_or(())?;
            let mut item = serde_json::Map::from_iter([
                (String::from("id"), json!(id)),
                (String::from("status"), json!(status)),
            ]);
            if let Some(description) = workflow
                .get("description")
                .filter(|value| value.is_string())
            {
                item.insert("description".to_owned(), description.clone());
            }
            items.push(Value::Object(item));
            Ok::<_, ()>(items)
        },
    );
    let Ok(items) = items else {
        return internal_error(headers);
    };
    let total = items.len();
    native_json(
        StatusCode::OK,
        json!({"workflows": items, "total": total}),
        headers,
    )
}

async fn get_workflow(storage: &ProjectReads, data: &Value, headers: &HeaderMap) -> Response {
    let Some(id) = data.get("id").and_then(Value::as_str) else {
        return invalid_id(headers);
    };
    let workflow =
        match crate::units::factory_workflow_live_catalog::get_active(&storage.pool, id).await {
            Ok(Some(workflow)) => workflow,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error": format!("No workflow with id \"{id}\".")}),
                    headers,
                );
            }
            Err(_) => return internal_error(headers),
        };
    let (Some(id), Some(status)) = (
        workflow.get("id").filter(|value| value.is_string()),
        workflow.get("status").filter(|value| value.is_string()),
    ) else {
        return internal_error(headers);
    };
    let mut result = serde_json::Map::from_iter([
        (String::from("id"), id.clone()),
        (String::from("status"), status.clone()),
    ]);
    for field in ["description", "inputSchema", "outputSchema", "graph"] {
        if let Some(value) = workflow.get(field).filter(|value| !value.is_null()) {
            result.insert(field.to_owned(), value.clone());
        }
    }
    native_json(StatusCode::OK, Value::Object(result), headers)
}

async fn delete_workflow(
    storage: &ProjectReads,
    readiness: &factory_mastra_api_stored_extra::Readiness,
    data: &Value,
    headers: &HeaderMap,
) -> Response {
    let Some(id) = data.get("id").and_then(Value::as_str) else {
        return invalid_id(headers);
    };
    if crate::units::factory_mastra_api_stored_extra::delete_workflow_definition(
        &storage.pool,
        readiness,
        id,
    )
    .await
    .is_err()
    {
        return internal_error(headers);
    }
    native_json(StatusCode::OK, json!({"ok": true, "id": id}), headers)
}

fn invalid_id(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid input",
            "issues": [{"field": "id", "message": "Expected string"}]
        }),
        headers,
    )
}

fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal Server Error"}),
        headers,
    )
}
