use super::super::{factory_request_gate, factory_scarlett_api_agents};
use super::{
    ProjectReads, invalid_issues, mutations, published_agent_in, read_body, received, response,
    snapshot_config_issues, validation,
};
use crate::units::parity::mastra::stored_scope::StoredScope;
use axum::{
    extract::{Extension, Path, Request},
    http::StatusCode,
    response::Response,
};
use serde_json::{Map, Value, json};

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(models): Extension<std::sync::Arc<super::models::Selections>>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if !factory_request_gate::local_request(&request) {
        return response(StatusCode::UNAUTHORIZED, "unauthorized", request.headers());
    }
    let headers = request.headers().clone();
    let scope = match StoredScope::require(&storage.pool, &request, &headers).await {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let prompts = validation::prompt_scope(request.extensions());
    let body = match read_body(request, &headers).await {
        Ok(body) => body,
        Err(error) => return error,
    };
    let Some(fields) = body.as_object() else {
        return factory_scarlett_api_agents::root_not_expected(received(&body), &headers);
    };
    let issues = clone_body_issues(fields);
    if !issues.is_empty() {
        return invalid_issues(issues, &headers);
    }
    let mut source = match clone_source(&storage.pool, &scope, &agent_id).await {
        Ok(Some(agent)) => agent,
        Ok(None) => {
            return response(
                StatusCode::NOT_FOUND,
                format!("Agent with id {agent_id} not found"),
                &headers,
            );
        }
        Err(error) => {
            tracing::error!(%error,"agent clone lookup failed");
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                &headers,
            );
        }
    };
    if let Err(error) = models.project(&scope, &agent_id, &mut source, false).await {
        tracing::error!(%error, "agent clone model selection read failed");
        return response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            &headers,
        );
    }
    let model_list = supported_model_list(&source);
    let clone = match clone_body(&source, fields, &agent_id, model_list.as_ref()) {
        Ok(clone) if snapshot_config_issues(&clone).is_empty() => clone,
        Err(CloneError::Invalid(issues)) => return invalid_issues(issues, &headers),
        _ => {
            return response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Agent configuration cannot be cloned",
                &headers,
            );
        }
    };
    mutations::create_from_body(
        &storage.pool,
        &scope,
        &prompts,
        &Value::Object(clone),
        &headers,
    )
    .await
}

async fn clone_source(
    pool: &sqlx::PgPool,
    scope: &StoredScope,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = factory_scarlett_api_agents::rendered_agent("agentDetails", id) {
        return Ok(Some(agent));
    }
    published_agent_in(pool, Some(scope), id).await
}

fn supported_model_list(source: &Value) -> Option<Value> {
    source
        .get("modelList")
        .and_then(Value::as_array)
        .map(|entries| {
            Value::Array(
                entries
                    .iter()
                    .filter_map(|entry| {
                        let model = entry.get("model").unwrap_or(entry);
                        let provider = model.get("provider").and_then(Value::as_str)?;
                        let model_id = model
                            .get("modelId")
                            .or_else(|| model.get("name"))
                            .and_then(Value::as_str)?;
                        let mut selected = entry.clone();
                        let selected = selected.as_object_mut()?;
                        selected.remove("model");
                        if let Some(model_version) = model
                            .get("modelVersion")
                            .or_else(|| selected.get("modelVersion"))
                        {
                            selected.insert("modelVersion".to_owned(), model_version.clone());
                        }
                        selected.insert("provider".to_owned(), json!(provider));
                        selected.insert("modelId".to_owned(), json!(model_id));
                        Some(Value::Object(std::mem::take(selected)))
                    })
                    .collect(),
            )
        })
}

fn clone_model(source: &Value) -> Result<Value, CloneError> {
    let model = &source["model"];
    let mut snapshot = Map::new();
    for key in ["provider", "name"] {
        let value = model[key]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or(CloneError::Uncloneable)?;
        snapshot.insert(key.to_owned(), json!(value));
    }
    let settings = &source["defaultOptions"]["modelSettings"];
    for (input, output) in [
        ("temperature", "temperature"),
        ("topP", "topP"),
        ("frequencyPenalty", "frequencyPenalty"),
        ("presencePenalty", "presencePenalty"),
        ("maxOutputTokens", "maxCompletionTokens"),
    ] {
        if let Some(value) = settings
            .get(input)
            .or_else(|| model.get(output))
            .filter(|v| v.is_number())
        {
            snapshot.insert(output.to_owned(), value.clone());
        }
    }
    Ok(Value::Object(snapshot))
}

fn clone_body_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    for field in ["newId", "newName", "authorId"] {
        if let Some(value) = body.get(field).filter(|value| !value.is_string()) {
            issues.push(json!({
                "field":field,
                "message":format!("Invalid input: expected string, received {}", received(value))
            }));
        }
    }
    if let Some(value) = body.get("metadata").filter(|value| !value.is_object()) {
        issues.push(json!({
            "field":"metadata",
            "message":format!("Invalid input: expected record, received {}", received(value))
        }));
    }
    issues
}

#[derive(Debug)]
enum CloneError {
    Invalid(Vec<Value>),
    Uncloneable,
}

fn clone_body(
    source: &Value,
    request: &Map<String, Value>,
    agent_id: &str,
    model_list: Option<&Value>,
) -> Result<Map<String, Value>, CloneError> {
    let mut clone = Map::new();
    let default_id = format!("{agent_id}-clone");
    let new_id = request
        .get("newId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(&default_id);
    let id = slug(new_id);
    if id.is_empty() {
        return Err(CloneError::Invalid(vec![json!({
            "field":"newId",
            "message":"Could not derive agent ID from newId. Please provide an explicit id."
        })]));
    }
    clone.insert("id".to_owned(), Value::String(id));

    let Some(name) = source.get("name").and_then(Value::as_str) else {
        return Err(CloneError::Uncloneable);
    };
    let name = request
        .get("newName")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{name} (Clone)"));
    clone.insert("name".to_owned(), Value::String(name));

    clone.insert("model".to_owned(), clone_model(source)?);
    for field in ["inputProcessors", "outputProcessors", "skills"] {
        if let Some(value) = source.get(field) {
            clone.insert(field.to_owned(), value.clone());
        }
    }
    if let Some(skills_format) = source
        .get("skills_format")
        .or_else(|| source.get("skillsFormat"))
        .and_then(Value::as_str)
    {
        clone.insert("skillsFormat".to_owned(), json!(skills_format));
    }
    if let Some(model_list) = model_list {
        clone.insert("modelList".to_owned(), model_list.clone());
    }

    let Some(instructions) = source.get("instructions") else {
        return Err(CloneError::Uncloneable);
    };
    clone.insert("instructions".to_owned(), clone_instructions(instructions));
    if let Some(description) = source
        .get("description")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        clone.insert(
            "description".to_owned(),
            Value::String(description.to_owned()),
        );
    }
    for field in ["tools", "workflows", "agents"] {
        if let Some(entries) = source
            .get(field)
            .and_then(Value::as_object)
            .filter(|entries| !entries.is_empty())
        {
            clone.insert(
                field.to_owned(),
                Value::Object(entries.keys().map(|key| (key.clone(), json!({}))).collect()),
            );
        }
    }
    if let Some(memory) = source.get("memory").filter(|memory| !memory.is_null()) {
        clone.insert("memory".to_owned(), memory.clone());
    }
    if let Some(options) = source.get("defaultOptions").and_then(Value::as_object) {
        const OPTION_FIELDS: [&str; 12] = [
            "maxSteps",
            "runId",
            "savePerStep",
            "activeTools",
            "toolChoice",
            "modelSettings",
            "returnScorerData",
            "requireToolApproval",
            "autoResumeSuspendedTools",
            "toolCallConcurrency",
            "maxProcessorRetries",
            "includeRawChunks",
        ];
        let selected = options
            .iter()
            .filter(|(field, _)| OPTION_FIELDS.contains(&field.as_str()))
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect::<Map<String, Value>>();
        if !selected.is_empty() {
            clone.insert("defaultOptions".to_owned(), Value::Object(selected));
        }
    }
    if let Some(scorers) = source.get("scorers").and_then(Value::as_object) {
        let selected = scorers
            .iter()
            .map(|(key, config)| {
                (
                    key.clone(),
                    config
                        .get("sampling")
                        .map_or_else(|| json!({}), |sampling| json!({"sampling":sampling})),
                )
            })
            .collect::<Map<String, Value>>();
        if !selected.is_empty() {
            clone.insert("scorers".to_owned(), Value::Object(selected));
        }
    }
    if let Some(metadata) = request.get("metadata") {
        clone.insert("metadata".to_owned(), metadata.clone());
    } else if let Some(metadata) = source.get("metadata").filter(|value| value.is_object()) {
        clone.insert("metadata".to_owned(), metadata.clone());
    }
    clone.insert("visibility".to_owned(), Value::String("private".to_owned()));
    clone.insert("autoPublish".to_owned(), Value::Bool(true));
    Ok(clone)
}

fn clone_instructions(value: &Value) -> Value {
    let contains_prompt_ref = value.as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| block.get("type").and_then(Value::as_str) == Some("prompt_block_ref"))
    });
    if contains_prompt_ref {
        value.clone()
    } else {
        Value::String(instructions_text(value))
    }
}

fn instructions_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(messages) => messages
            .iter()
            .filter_map(|message| match message {
                Value::String(text) => Some(text.as_str()),
                Value::Object(map) => map.get("content").and_then(Value::as_str),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(map) => map
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

pub(super) fn slug(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut needs_dash = false;
    for character in value.to_lowercase().chars() {
        if character.is_ascii_alphanumeric() {
            if needs_dash && !output.is_empty() {
                output.push('-');
            }
            output.push(character);
            needs_dash = false;
        } else {
            needs_dash = true;
        }
    }
    output
}
