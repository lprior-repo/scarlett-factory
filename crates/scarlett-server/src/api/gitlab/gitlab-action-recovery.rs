use super::*;

fn marker(key: uuid::Uuid) -> String {
    format!("<!-- scarlett-operation:{key} -->")
}

fn marked(operation: &Operation, key: uuid::Uuid) -> Operation {
    let mut request = operation.clone();
    if request.method == Method::POST {
        let field = match request.resource {
            None => Some("description"),
            Some("discussions") => Some("body"),
            _ => None,
        };
        if let Some(field) = field && let Some(payload) = request.payload.as_mut() {
            let text = payload[field].as_str().unwrap_or_default();
            payload[field] = json!(format!("{text}\n\n{}", marker(key)));
        }
    }
    request
}

pub(super) async fn send_write(client: &DirectGitLab, project: u64, operation: &Operation, key: uuid::Uuid) -> Result<StatusResponse, ProviderError> {
    call_provider(client, project, &marked(operation, key), Some(key)).await
}

pub(super) async fn reconcile(client: &DirectGitLab, project: u64, operation: &Operation, key: uuid::Uuid) -> Option<StatusResponse> {
    let mut read = operation.clone();
    read.method = Method::GET;
    read.payload = None;
    if operation.method == Method::PUT {
        read.resource = None;
        let result = call_provider(client, project, &read, None).await.ok()?;
        return mutation_matches(operation, project, &result.body).then_some(result);
    }
    let mut found = None;
    for page in 1..=MAX_PAGE {
        read.query = Some(page);
        let result = call_provider(client, project, &read, None).await.ok()?;
        for item in result.body["items"].as_array()? {
            if created_matches(operation, project, item, key) {
                if found.is_some() { return None; }
                found = Some(item.clone());
            }
        }
        if result.body["nextPage"].is_null() {
            return found.map(|body| StatusResponse { status: StatusCode::CREATED, body });
        }
    }
    None
}

fn mutation_matches(operation: &Operation, project: u64, body: &Value) -> bool {
    if body["iid"].as_u64() != operation.iid || body["target_project_id"].as_u64() != Some(project) {
        return false;
    }
    if operation.resource == Some("merge") {
        return valid_write_response(operation, body);
    }
    let Some(payload) = operation.payload.as_ref().and_then(Value::as_object) else { return false };
    payload.iter().all(|(field, expected)| match field.as_str() {
        "state_event" if expected == "close" => body["state"] == "closed",
        "state_event" if expected == "reopen" => body["state"] == "opened",
        "state_event" => false,
        field => body[field] == *expected,
    })
}

fn created_matches(operation: &Operation, project: u64, body: &Value, key: uuid::Uuid) -> bool {
    let expected = marker(key);
    match operation.resource {
        None => body["iid"].as_u64().is_some_and(|id| id > 0)
            && body["target_project_id"].as_u64() == Some(project)
            && body["source_project_id"].as_u64() == Some(project)
            && body["description"].as_str().is_some_and(|text| text.ends_with(&expected))
            && operation.payload.as_ref().is_some_and(|payload| {
                ["source_branch", "target_branch", "title"].iter().all(|field| body[*field] == payload[*field])
            }),
        Some("discussions") => body["id"].as_str().is_some_and(|id| !id.is_empty())
            && body["notes"].as_array().is_some_and(|notes| notes.iter().any(|note| note["body"].as_str().is_some_and(|text| text.ends_with(&expected)))),
        Some("pipelines") => false,
        _ => false,
    }
}
