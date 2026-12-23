use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::rig_http::RigHttp;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

use super::provider::provider_http;
use super::{ToolPolicy, native_json, provider_status_error, provider_transport_error, request};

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
    preserve_incomplete_status(&mut body);
    Ok((response.headers, body))
}

fn preserve_incomplete_status(body: &mut Value) {
    if body["status"] == "completed"
        && body
            .get("incomplete_details")
            .is_some_and(|details| !details.is_null())
    {
        body["status"] = json!("incomplete");
    }
}

#[cfg(test)]
mod response_status_tests {
    use axum::{Router, body::Body, http::StatusCode, routing::post};
    use scarlett_runtime::turn::{provider::WireRequest, rig_http::RigHttp};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    use super::{preserve_incomplete_status, send};

    #[test]
    fn preserves_upstream_incomplete_status_and_contradictory_details() {
        let mut incomplete = json!({"status":"incomplete"});
        preserve_incomplete_status(&mut incomplete);
        assert_eq!(incomplete["status"], "incomplete");

        let mut contradictory = json!({
            "status":"completed",
            "incomplete_details":{"reason":"max_output_tokens"}
        });
        preserve_incomplete_status(&mut contradictory);
        assert_eq!(contradictory["status"], "incomplete");

        let mut provider_incomplete = json!({
            "status":"incomplete",
            "incomplete_details":{"reason":"content_filter"}
        });
        let expected_details = provider_incomplete["incomplete_details"].clone();
        preserve_incomplete_status(&mut provider_incomplete);
        assert_eq!(provider_incomplete["status"], "incomplete");
        assert_eq!(provider_incomplete["incomplete_details"], expected_details);
    }

    #[tokio::test]
    async fn send_returns_normalized_incomplete_status_and_provider_details() {
        let app = Router::new().route(
            "/v1/responses",
            post(|| async {
                (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    Body::from(r#"{"id":"resp_fixture","status":"completed","incomplete_details":{"reason":"max_output_tokens"},"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"partial answer"}]}],"custom":"preserved"}"#),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local fixture");
        let address = listener.local_addr().expect("read fixture address");
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve local fixture");
        });
        let wire = WireRequest {
            path: "/responses".to_owned(),
            headers: Default::default(),
            body: json!({}),
        };

        let (headers, body) = send(
            &RigHttp::new(format!("http://{address}/v1")).expect("fixture http client"),
            &wire,
            &Default::default(),
        )
        .await
        .expect("successful provider response is returned");
        assert_eq!(
            headers[axum::http::header::CONTENT_TYPE],
            "application/json"
        );
        assert_eq!(body["status"], "incomplete");
        assert_eq!(body["incomplete_details"]["reason"], "max_output_tokens");
        assert_eq!(body["id"], "resp_fixture");
        assert_eq!(body["custom"], "preserved");
        assert_eq!(body["output"][0]["content"][0]["text"], "partial answer");
        server.abort();
    }

    #[test]
    fn leaves_other_upstream_statuses_unchanged() {
        for status in ["completed", "failed", "in_progress", "cancelled", "queued"] {
            let mut body = json!({"status":status,"incomplete_details":null});
            preserve_incomplete_status(&mut body);
            assert_eq!(body["status"], Value::String(status.to_owned()));
        }
    }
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
