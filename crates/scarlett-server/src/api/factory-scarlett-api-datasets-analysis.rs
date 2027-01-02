use super::structured::{generate_clusters, generate_items, load_dataset_details};
use super::*;

#[path = "factory-scarlett-api-datasets-compare.rs"]
mod compare;
pub(super) use compare::compare_experiments;
#[path = "factory-scarlett-api-datasets-output-processor.rs"]
pub(super) mod output_processor;
#[path = "factory-scarlett-api-datasets-targeted-results.rs"]
pub(super) mod targeted_results;
#[path = "factory-scarlett-api-datasets-targeted-run.rs"]
pub(super) mod targeted_run;

pub(super) async fn generate_dataset_items(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    if bytes.is_empty() {
        return empty_body_error(&headers);
    }
    let value = match super::experiments::input::decode_json(&bytes) {
        Some(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    for field in ["modelId", "prompt"] {
        if let Some(issue) = validation_issue(&value, field, "string") {
            issues.push(issue);
        }
    }
    if value.get("count").is_some_and(|count| !count.is_number())
        && let Some(issue) = validation_issue(&value, "count", "number")
    {
        issues.push(issue);
    }
    if let Some(count) = value.get("count").and_then(Value::as_f64) {
        if count.fract() != 0.0 {
            issues.push(
                json!({"field":"count","message":"Invalid input: expected int, received number"}),
            );
        } else if count < 1.0 {
            issues.push(json!({"field":"count","message":"Too small: expected number to be >=1"}));
        } else if count > 50.0 {
            issues.push(json!({"field":"count","message":"Too big: expected number to be <=50"}));
        }
    }
    if let Some(context) = value.get("agentContext") {
        if !context.is_object() {
            issues.push(json!({"field":"agentContext","message":format!("Invalid input: expected object, received {}", json_type_name(Some(context)))}));
        } else {
            for field in ["description", "instructions"] {
                if context.get(field).is_none() {
                    continue;
                }
                if let Some(issue) = validation_issue(context, field, "string") {
                    issues.push(
                        json!({"field":format!("agentContext.{field}"),"message":issue["message"]}),
                    );
                }
            }
            if context.get("tools").is_some_and(|tools| {
                !tools
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            }) {
                issues.push(json!({"field":"agentContext.tools","message":"Invalid input: expected array of strings"}));
            }
        }
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let dataset = match load_dataset_details(pool, dataset_id).await {
        Ok(Some(dataset)) => dataset,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error generating dataset items"}),
                &headers,
            );
        }
    };
    let count = value.get("count").and_then(Value::as_f64).unwrap_or(5.0) as usize;
    match generate_items(
        &dataset,
        value["modelId"].as_str().unwrap_or_default(),
        count,
        value["prompt"].as_str().unwrap_or_default(),
        value.get("agentContext"),
    )
    .await
    {
        Ok(output) => native_json(StatusCode::OK, output, &headers),
        Err((status, message)) => native_json(status, json!({"error":message}), &headers),
    }
}

pub(super) async fn cluster_failures(request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    if bytes.is_empty() {
        return empty_body_error(&headers);
    }
    let value = match super::experiments::input::decode_json(&bytes) {
        Some(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    if let Some(issue) = validation_issue(&value, "modelId", "string") {
        issues.push(issue);
    }
    if let Some(issue) = validation_issue(&value, "items", "array") {
        issues.push(issue);
    } else if let Some(items) = value.get("items").and_then(Value::as_array) {
        for (index, item) in items.iter().enumerate() {
            let prefix = format!("items.{index}");
            if !item.is_object() {
                issues.push(json!({"field":prefix,"message":format!("Invalid input: expected object, received {}", json_type_name(Some(item)))}));
                continue;
            }
            if let Some(issue) = validation_issue(item, "id", "string") {
                issues.push(json!({"field":format!("{prefix}.id"),"message":issue["message"]}));
            }
            if item.get("input").is_none() {
                issues.push(json!({"field":format!("{prefix}.input"),"message":"Invalid input: expected nonoptional, received undefined"}));
            }
            if item.get("error").is_some_and(|error| !error.is_string()) {
                issues.push(json!({"field":format!("{prefix}.error"),"message":"Invalid input: expected string"}));
            }
            if item.get("scores").is_some_and(|scores| {
                !scores
                    .as_object()
                    .is_some_and(|scores| scores.values().all(Value::is_number))
            }) {
                issues.push(json!({"field":format!("{prefix}.scores"),"message":"Invalid input: expected record of numbers"}));
            }
            if item.get("existingTags").is_some_and(|tags| {
                !tags
                    .as_array()
                    .is_some_and(|tags| tags.iter().all(Value::is_string))
            }) {
                issues.push(json!({"field":format!("{prefix}.existingTags"),"message":"Invalid input: expected array of strings"}));
            }
        }
    }
    if let Some(items) = value.get("items").and_then(Value::as_array) {
        if items.is_empty() {
            issues.push(
                json!({"field":"items","message":"Too small: expected array to have >=1 items"}),
            );
        } else if items.len() > 200 {
            issues.push(
                json!({"field":"items","message":"Too big: expected array to have <=200 items"}),
            );
        }
    }
    if value.get("availableTags").is_some_and(|tags| {
        !tags
            .as_array()
            .is_some_and(|tags| tags.iter().all(Value::is_string))
    }) {
        issues.push(
            json!({"field":"availableTags","message":"Invalid input: expected array of strings"}),
        );
    }
    if value
        .get("prompt")
        .is_some_and(|prompt| !prompt.is_string())
    {
        issues.push(json!({"field":"prompt","message":"Invalid input: expected string"}));
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let available_tags: Vec<String> = value["availableTags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let items = value["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match generate_clusters(
        value["modelId"].as_str().unwrap_or_default(),
        items,
        &available_tags,
        value["prompt"].as_str().filter(|prompt| !prompt.is_empty()),
    )
    .await
    {
        Ok(output) => native_json(StatusCode::OK, output, &headers),
        Err((status, message)) => native_json(status, json!({"error":message}), &headers),
    }
}
