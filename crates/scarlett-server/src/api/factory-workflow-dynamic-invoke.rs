use axum::{
    body::{Body, to_bytes},
    extract::{Extension, Path, Request},
    http::{HeaderMap, Method, StatusCode, header},
};
use serde_json::{Value, json};

use super::{
    ProjectReads, factory_scarlett_api_agent_generate, factory_scarlett_api_agents,
    factory_scarlett_api_workflows::dynamic::Services,
};

#[derive(Debug, thiserror::Error)]
pub(super) enum InvokeError {
    #[error("Could not construct native invocation: {0}")]
    Request(String),
    #[error("Native invocation failed with HTTP {status}: {message}")]
    Http { status: StatusCode, message: String },
    #[error("Native invocation returned invalid JSON: {0}")]
    Json(String),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn invoke_agent<'a>(
    services: &'a Services<'_>,

    agent_id: &'a str,
    workflow_id: &'a str,
    run_id: &'a str,
    step_id: &'a str,
    input: &'a Value,
    output_schema: Option<&'a Value>,
    request_context: &'a Value,
) -> futures_util::future::BoxFuture<'a, Result<Value, InvokeError>> {
    Box::pin(async move {
        let mut body = match input {
            Value::Object(input) => {
                let prompt = input.get("prompt").and_then(Value::as_str).ok_or_else(|| {
                    InvokeError::Request("agent step input must contain a string prompt".to_owned())
                })?;
                json!({"messages":prompt,"activeTools":[]})
            }
            _ => {
                return Err(InvokeError::Request(
                    "agent step input must be an object".to_owned(),
                ));
            }
        };
        // An agent run id is used once, and a loop, foreach or rerun repeats the same step.
        body["runId"] = json!(format!(
            "{workflow_id}:{run_id}:{step_id}:{}",
            uuid::Uuid::new_v4()
        ));
        body["requestContext"] = request_context.clone();
        if agent_id == "code-agent" {
            let resource = request_context
                .get("scarlett__resourceId")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .unwrap_or(crate::units::factory_request_auth::LOCAL_USER_ID);
            body["memory"] = json!({"thread":uuid::Uuid::new_v4().to_string(),"resource":resource});
        }
        if let Some(model) = request_context
            .pointer("/controller/session/modelId")
            .and_then(Value::as_str)
        {
            body["model"] = json!(model);
        }
        if let Some(output_schema) = output_schema {
            body["instructions"] = json!([{
                "role":"system",
                "content":format!("Return exactly one JSON value that conforms to this JSON Schema. Do not include prose or Markdown.\n{}", output_schema)
            }]);
        }
        let request = request_with_body(
            Method::POST,
            &format!("/api/agents/{agent_id}/generate"),
            body,
            services.headers,
        )?;
        let mut request = request;
        *request.extensions_mut() = services.extensions.clone();
        let response = factory_scarlett_api_agent_generate::handle(
            Extension(services.storage.clone()),
            services.extensions.get().cloned().map(Extension),
            #[cfg(test)]
            services.extensions.get().cloned().map(Extension),
            request,
        )
        .await;
        let (status, value) = response_json(response).await?;
        if !status.is_success() {
            return Err(InvokeError::Http {
                status,
                message: value
                    .get("error")
                    .and_then(Value::as_str)
                    .map_or_else(|| value.to_string(), str::to_owned),
            });
        }
        let text = value.get("text").and_then(Value::as_str).ok_or_else(|| {
            InvokeError::Request("native agent response has no text output".to_owned())
        })?;
        if let Some(output_schema) = output_schema {
            let parsed: Value =
                serde_json::from_str(text).map_err(|error| InvokeError::Json(error.to_string()))?;
            if !matches_schema(&parsed, output_schema) {
                return Err(InvokeError::Request(
                    "native agent output does not match its declared JSON Schema".to_owned(),
                ));
            }
            return Ok(parsed);
        }
        Ok(json!({"text": text}))
    })
}

pub(super) fn invoke_tool<'a>(
    storage: &'a ProjectReads,
    tool_id: &'a str,
    input: &'a Value,
    headers: &'a HeaderMap,
) -> futures_util::future::BoxFuture<'a, Result<Value, InvokeError>> {
    Box::pin(async move {
        let request = request_with_body(
            Method::POST,
            &format!("/api/tools/{tool_id}/execute"),
            json!({"data": input}),
            headers,
        )?;
        let response = factory_scarlett_api_agents::execute_tool(
            Extension(storage.clone()),
            Path(tool_id.to_owned()),
            request,
        )
        .await;
        let (status, value) = response_json(response).await?;
        if !status.is_success() {
            return Err(InvokeError::Http {
                status,
                message: value
                    .get("error")
                    .and_then(Value::as_str)
                    .map_or_else(|| value.to_string(), str::to_owned),
            });
        }
        Ok(value)
    })
}

pub(super) fn request_with_body(
    method: Method,
    uri: &str,
    body: Value,
    headers: &HeaderMap,
) -> Result<Request, InvokeError> {
    let bytes =
        serde_json::to_vec(&body).map_err(|error| InvokeError::Request(error.to_string()))?;
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::from(bytes))
        .map_err(|error| InvokeError::Request(error.to_string()))?;
    let request_headers = request.headers_mut();
    *request_headers = headers.clone();
    request_headers.remove(header::CONTENT_LENGTH);
    request_headers.remove(header::TRANSFER_ENCODING);
    request_headers.insert(
        header::CONTENT_TYPE,
        "application/json"
            .parse()
            .map_err(|error| InvokeError::Request(format!("invalid content type: {error}")))?,
    );
    if !request_headers.contains_key(header::HOST) {
        return Err(InvokeError::Request(
            "native invocation requires the caller's Host header".to_owned(),
        ));
    }
    Ok(request)
}

pub(super) async fn response_json(
    response: axum::response::Response,
) -> Result<(StatusCode, Value), InvokeError> {
    let status = response.status();
    let body = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .map_err(|error| InvokeError::Request(error.to_string()))?;
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).map_err(|error| InvokeError::Json(error.to_string()))?
    };
    Ok((status, value))
}

pub(super) fn matches_schema(value: &Value, schema: &Value) -> bool {
    let Some(schema) = schema.as_object() else {
        return false;
    };
    if let Some(kind) = schema.get("type") {
        let matches_type = |kind: &str| match kind {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "number" => value.is_number(),
            "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => false,
        };
        let accepted = kind.as_str().is_some_and(matches_type)
            || kind
                .as_array()
                .is_some_and(|kinds| kinds.iter().filter_map(Value::as_str).any(matches_type));
        if !accepted {
            return false;
        }
    }
    if schema
        .get("const")
        .is_some_and(|expected| expected != value)
        || schema.get("enum").is_some_and(|values| {
            !values
                .as_array()
                .is_some_and(|values| values.contains(value))
        })
    {
        return false;
    }
    if let Some(text) = value.as_str() {
        if schema
            .get("minLength")
            .and_then(Value::as_u64)
            .is_some_and(|minimum| text.chars().count() < minimum as usize)
            || schema
                .get("maxLength")
                .and_then(Value::as_u64)
                .is_some_and(|maximum| text.chars().count() > maximum as usize)
        {
            return false;
        }
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
            && !regex::Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(text))
        {
            return false;
        }
    }
    if let Some(number) = value.as_f64()
        && (schema
            .get("minimum")
            .and_then(Value::as_f64)
            .is_some_and(|minimum| number < minimum)
            || schema
                .get("maximum")
                .and_then(Value::as_f64)
                .is_some_and(|maximum| number > maximum)
            || schema
                .get("exclusiveMinimum")
                .and_then(Value::as_f64)
                .is_some_and(|minimum| number <= minimum)
            || schema
                .get("exclusiveMaximum")
                .and_then(Value::as_f64)
                .is_some_and(|maximum| number >= maximum)
            || schema
                .get("multipleOf")
                .and_then(Value::as_f64)
                .is_some_and(|multiple| {
                    multiple <= 0.0 || (number / multiple).fract().abs() > f64::EPSILON
                }))
    {
        return false;
    }
    if let Some(object) = value.as_object() {
        if schema
            .get("minProperties")
            .and_then(Value::as_u64)
            .is_some_and(|minimum| object.len() < minimum as usize)
            || schema
                .get("maxProperties")
                .and_then(Value::as_u64)
                .is_some_and(|maximum| object.len() > maximum as usize)
        {
            return false;
        }
        if let Some(required) = schema.get("required").and_then(Value::as_array)
            && required
                .iter()
                .filter_map(Value::as_str)
                .any(|key| !object.contains_key(key))
        {
            return false;
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object)
            && properties.iter().any(|(key, child_schema)| {
                object
                    .get(key)
                    .is_some_and(|child| !matches_schema(child, child_schema))
            })
        {
            return false;
        }
        if schema.get("additionalProperties") == Some(&Value::Bool(false))
            && object.keys().any(|key| {
                schema
                    .get("properties")
                    .and_then(|props| props.get(key))
                    .is_none()
            })
        {
            return false;
        }
        if let Some(additional) = schema
            .get("additionalProperties")
            .filter(|additional| additional.is_object())
            && object.iter().any(|(key, child)| {
                schema
                    .get("properties")
                    .and_then(|props| props.get(key))
                    .is_none()
                    && !matches_schema(child, additional)
            })
        {
            return false;
        }
    }
    if let Some(array) = value.as_array() {
        if schema
            .get("minItems")
            .and_then(Value::as_u64)
            .is_some_and(|minimum| array.len() < minimum as usize)
            || schema
                .get("maxItems")
                .and_then(Value::as_u64)
                .is_some_and(|maximum| array.len() > maximum as usize)
        {
            return false;
        }
        if let Some(items) = schema.get("items").filter(|items| items.is_object())
            && array.iter().any(|item| !matches_schema(item, items))
        {
            return false;
        }
    }
    true
}
