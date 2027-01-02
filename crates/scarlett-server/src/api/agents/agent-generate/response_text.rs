use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::rig_http::RigHttp;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

use super::super::ProjectReads;
use super::route::Route;
use super::{
    AgentProvider, ToolPolicy, native_json, provider_status_error, provider_transport_error,
    request, text_completion,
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

fn inject_json_object_instruction(provider: AgentProvider, body: &mut Value) {
    let field = match provider {
        AgentProvider::Native(WireKind::Anthropic) => {
            match &mut body["system"] {
                Value::Array(parts) => {
                    parts.push(json!({"type":"text","text":JSON_OBJECT_INJECTION}));
                }
                Value::String(system) => {
                    system.push_str("\n\n");
                    system.push_str(JSON_OBJECT_INJECTION);
                }
                system => *system = json!(JSON_OBJECT_INJECTION),
            }
            return;
        }
        AgentProvider::Native(WireKind::OpenAi) => "input",
        AgentProvider::Chat(_) => "messages",
    };
    let Some(input) = body.get_mut(field).and_then(Value::as_array_mut) else {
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
    use axum::{Router, routing::post};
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
    async fn buffered_incomplete_and_failed_tool_batches_never_dispatch() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use scarlett_runtime::turn::responses_tool_loop::{self, Resolution, Resolver};

        struct Tools(AtomicUsize);
        impl Resolver for Tools {
            async fn resolve(&self, _: &str, _: &str) -> Resolution {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok(Some(Ok(json!({"written":true}))))
            }
        }
        let app = Router::new().route("/v1/responses", post(|axum::Json(body): axum::Json<Value>| async move {
            let mut reply = json!({"id":"resp_fixture","output":[
                {"type":"function_call","status":"completed","id":"one","call_id":"one","name":"task_write","arguments":"{}"},
                {"type":"function_call","status":"completed","id":"two","call_id":"two","name":"task_write","arguments":"{}"}
            ]});
            match body["fixture"].as_str().expect("fixture") {
                "incomplete item" => { reply["status"] = json!("completed"); reply["output"][1]["status"] = json!("incomplete"); }
                "contradictory details" => { reply["status"] = json!("completed"); reply["incomplete_details"] = json!({"reason":"max_output_tokens"}); }
                status => reply["status"] = json!(status),
            }
            axum::Json(reply)
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fixture");
        let address = listener.local_addr().expect("fixture address");
        let server = tokio::spawn(async move { axum::serve(listener, app).await.expect("serve fixture"); });
        let http = RigHttp::new(format!("http://{address}/v1")).expect("fixture client");
        let headers = Default::default();
        for fixture in ["incomplete", "failed", "incomplete item", "contradictory details"] {
            let wire = WireRequest { path:"/responses".to_owned(),
                headers:[("content-type".to_owned(), "application/json".to_owned())].into(),
                body:json!({"model":"gpt-4o-mini","input":[],"fixture":fixture}) };
            let (_, body) = send(&http, &wire, &headers).await.expect("provider response");
            let tools = Tools(AtomicUsize::new(0));
            let outcome = responses_tool_loop::run_classified(
                |_| async { panic!("{fixture}: incomplete batch sent a continuation") },
                &wire, (body, json!({})), &tools, &["task_write"],
            ).await;
            assert_eq!(tools.0.load(Ordering::Relaxed), 0, "{fixture}");
            assert!(matches!(outcome, Err(responses_tool_loop::Error::Step(_))), "{fixture}: {outcome:?}");
        }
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

#[allow(clippy::too_many_arguments)]
pub(in super::super) async fn execute(
    storage: &ProjectReads,
    owner: &str,
    model: &str,
    input: &Value,
    agent: &Value,
    tool_policy: ToolPolicy,
    format: Option<&TextFormat>,
    headers: &HeaderMap,
    funding: Option<scarlett_runtime::turn::funded_http::CallFunding>,
) -> Result<Value, Response> {
    let bad_request =
        |message: String| native_json(StatusCode::BAD_REQUEST, json!({"error":message}), headers);
    let request::Turns::Native(turns) = request::parse_turns(input) else {
        return Err(bad_request("Invalid text input".to_owned()));
    };
    let (provider_name, model_id) = model
        .split_once('/')
        .ok_or_else(|| bad_request(format!("Model \"{model}\" has no provider")))?;
    let unconfigured = || {
        native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":format!("Model provider \"{provider_name}\" is not configured")}),
            headers,
        )
    };
    let route = Route::resolve(storage, owner, provider_name, false, headers)
        .await?
        .ok_or_else(unconfigured)?;
    let provider = route.provider();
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
    let mut wire = request::provider_request(provider, model_id, &system, &turns, false, &[], None)
        .map_err(|error| provider_transport_error(&error, headers))?;
    match format {
        Some(TextFormat::JsonObject) => {
            inject_json_object_instruction(provider, &mut wire.body);
        }
        Some(TextFormat::JsonSchema {
            schema,
            strict,
            name,
            description,
        }) => apply_json_schema(
            provider,
            &mut wire.body,
            schema,
            *strict,
            name,
            description.as_deref(),
        ),
        None => {}
    }
    if provider == AgentProvider::Native(WireKind::OpenAi) {
        apply_openai_instruction_roles(model_id, &mut wire.body);
        wire.body["store"] = json!(false);
        tool_policy.apply(&mut wire.body);
    }
    let tenant = format!("user:{owner}");
    let http = route
        .http(&mut wire, &tenant, &format!("responses:{model}"), funding)
        .ok_or_else(unconfigured)?
        .map_err(|error| provider_transport_error(&error, headers))?;
    let (_, body) = send(&http, &wire, headers).await?;
    match provider {
        AgentProvider::Native(WireKind::OpenAi) => Ok(body),
        _ => {
            text_completion::responses_body(provider, &body).map_err(|_| invalid_response(headers))
        }
    }
}

pub(super) fn apply_json_schema(
    provider: AgentProvider,
    body: &mut Value,
    schema: &Value,
    strict: bool,
    name: &str,
    description: Option<&str>,
) {
    if provider == AgentProvider::Native(WireKind::Anthropic) {
        body["output_config"] = json!({"format":{"type":"json_schema","schema":schema}});
        return;
    }
    let mut format = json!({"strict":strict,"name":name});
    if let Some(description) = description {
        format["description"] = json!(description);
    }
    format["schema"] = schema.clone();
    if matches!(provider, AgentProvider::Chat(_)) {
        body["response_format"] = json!({"type":"json_schema","json_schema":format});
    } else {
        format["type"] = json!("json_schema");
        body["text"] = json!({"format":format});
    }
}
