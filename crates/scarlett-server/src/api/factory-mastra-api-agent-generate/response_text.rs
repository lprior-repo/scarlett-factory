use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::rig_http::RigHttp;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

use super::{
    ToolPolicy, native_json, provider_http, provider_status_error, provider_transport_error,
    request,
};

#[derive(Debug, Clone, PartialEq)]
pub(in super::super) enum TextFormat {
    JsonObject,
    JsonSchema {
        schema: Value,
        strict: bool,
        name: String,
        description: Option<String>,
    },
}

const JSON_OBJECT_INJECTION: &str = concat!(
    "JSON schema:\n",
    "{\"type\":\"object\",\"additionalProperties\":true}\n",
    "You MUST answer with a JSON object that matches the JSON schema above."
);

fn inject_json_object_instruction(body: &mut Value) {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    for item in input.iter_mut() {
        if item["role"].as_str() != Some("system") {
            continue;
        }
        match item.get_mut("content") {
            Some(Value::String(content)) => {
                content.push_str("\n\n");
                content.push_str(JSON_OBJECT_INJECTION);
            }
            Some(Value::Array(parts)) => {
                parts.push(json!({"type":"text","text":JSON_OBJECT_INJECTION}))
            }
            _ => {}
        }
        return;
    }
    input.insert(0, json!({"role":"system","content":JSON_OBJECT_INJECTION}));
}

pub(super) fn invalid_response(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({"error":"Invalid response from model provider"}),
        headers,
    )
}

pub(super) async fn send(
    http: &RigHttp,
    wire: &WireRequest,
    headers: &HeaderMap,
) -> Result<(HeaderMap, Value), Response> {
    let response = http
        .send_raw(wire)
        .await
        .map_err(|error| provider_transport_error(&error, headers))?;
    if !(200..300).contains(&response.status) {
        return Err(provider_status_error(response.status, headers));
    }
    let mut body = serde_json::from_slice(&response.body).map_err(|_| invalid_response(headers))?;
    super::usage::js_numbers(&mut body);
    Ok((response.headers, body))
}

pub(super) fn apply_openai_instruction_roles(model: &str, body: &mut Value) {
    if request::uses_developer_instructions(model)
        && let Some(input) = body.get_mut("input").and_then(Value::as_array_mut)
    {
        for item in input.iter_mut().filter(|item| item["role"] == "system") {
            item["role"] = json!("developer");
        }
    }
}

pub(in super::super) async fn execute(
    model: &str,
    input: &Value,
    agent: &Value,
    tool_policy: ToolPolicy,
    format: Option<&TextFormat>,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let request::Turns::Native(turns) = request::parse_turns(input) else {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid text input"}),
            headers,
        ));
    };
    let instructions = request::instructions(input, agent).map_err(|error| {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":error}),
            headers,
        )
    })?;
    let system: Vec<_> = instructions
        .iter()
        .map(|instruction| instruction.text.as_ref())
        .collect();
    let mut wire =
        request::provider_request(WireKind::OpenAi, model, &system, &turns, false, &[], None)
            .map_err(|error| provider_transport_error(&error, headers))?;
    match format {
        Some(TextFormat::JsonObject) => {
            inject_json_object_instruction(&mut wire.body);
        }
        Some(TextFormat::JsonSchema {
            schema,
            strict,
            name,
            description,
        }) => {
            let mut wire_format = json!({"type":"json_schema","strict":*strict,"name":name});
            if let Some(description) = description {
                wire_format["description"] = json!(description);
            }
            wire_format["schema"] = schema.clone();
            wire.body["text"] = json!({"format":wire_format});
        }
        None => {}
    }
    apply_openai_instruction_roles(model, &mut wire.body);
    wire.body["store"] = json!(false);
    tool_policy.apply(&mut wire.body);
    let http = provider_http(WireKind::OpenAi, &mut wire)
        .ok_or_else(|| {
            native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"OpenAI provider is not configured"}),
                headers,
            )
        })?
        .map_err(|error| provider_transport_error(&error, headers))?;
    send(&http, &wire, headers).await.map(|(_, body)| body)
}
