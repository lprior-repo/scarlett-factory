use axum::{
    body::Body,
    http::{HeaderValue, header},
};
use futures_util::StreamExt;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Format {
    Data,
    Text,
}

impl Format {
    pub(super) fn from_input(input: &Value) -> Self {
        if scarlett_core::contracts::provider_registry::js::truthy(input.get("output")) {
            Self::Text
        } else {
            Self::Data
        }
    }
    pub(super) fn response(self, response: Response) -> Response {
        if !response.status().is_success()
            || !response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|header| header.as_bytes().starts_with(b"text/event-stream"))
        {
            return response;
        }
        let (mut parts, body) = response.into_parts();
        parts.headers.remove(header::CONTENT_LENGTH);
        parts.headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        parts
            .headers
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        if matches!(self, Self::Data) {
            parts
                .headers
                .insert("x-vercel-ai-data-stream", HeaderValue::from_static("v1"));
        }
        let chunks = body.into_data_stream().map(move |chunk| {
            let bytes = chunk.map_err(std::io::Error::other)?;
            let events = std::str::from_utf8(&bytes).map_err(std::io::Error::other)?;
            encode(events, self)
        });
        Response::from_parts(parts, Body::from_stream(chunks))
    }
}
use super::{invalid_request, native_json};
use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};

pub(super) fn normalize(input: &mut Value, headers: &HeaderMap) -> Result<(), Response> {
    let Some(fields) = input.as_object_mut() else {
        return Ok(());
    };
    for key in ["resourceId", "resourceid", "threadId"] {
        if fields.get(key).is_some_and(|v| !v.is_string()) {
            return Err(invalid_request(headers, key, "Expected string"));
        }
    }
    let thread = fields.remove("threadId").filter(|v| v != "");
    let resource = fields
        .remove("resourceId")
        .or_else(|| fields.remove("resourceid"))
        .filter(|v| v != "");
    match (thread, resource) {
        (Some(thread), Some(resource)) => {
            fields.insert(
                "memory".into(),
                json!({"thread":thread,"resource":resource}),
            );
        }
        (None, None) => {}
        _ => {
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Both threadId or resourceId must be provided"}),
                headers,
            ));
        }
    }
    if let Some(system) = fields.remove("system") {
        fields.entry("instructions").or_insert(system);
    }
    if let Some(context) = fields.remove("context") {
        let Value::Array(mut context) = context else {
            return Err(invalid_request(headers, "context", "Expected array"));
        };
        if let Some(messages) = fields.get_mut("messages") {
            match messages {
                Value::Array(items) if !items.is_empty() => context.append(items),
                Value::String(text) if !text.is_empty() => {
                    context.push(json!({"role":"user","content":std::mem::take(text)}))
                }
                Value::Object(_) => context.push(messages.take()),
                _ => return Ok(()),
            }
            *messages = Value::Array(context);
        }
    }
    Ok(())
}

fn encode(chunk: &str, format: Format) -> Result<String, std::io::Error> {
    let mut output = String::new();
    for data in chunk
        .split("\n\n")
        .filter_map(|frame| frame.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
    {
        let event: Value = serde_json::from_str(data)?;
        if matches!(format, Format::Text) {
            if event["type"] == "text-delta"
                && let Some(text) = event["payload"]["text"].as_str()
            {
                output.push_str(text);
            }
            if event["type"] == "error" {
                return Err(std::io::Error::other("Invalid streaming response"));
            }
            continue;
        }
        match event["type"].as_str() {
            Some("text-delta") => {
                if let Some(text) = event["payload"]["text"].as_str() {
                    part(&mut output, "0:", text)?;
                }
            }
            Some("tool-call-streaming-start" | "tool-call-input-streaming-start") => {
                part(
                    &mut output,
                    "b:",
                    json!({
                        "toolCallId":event["payload"]["toolCallId"],
                        "toolName":event["payload"]["toolName"]
                    }),
                )?;
            }
            Some("tool-call-delta") => {
                let payload = &event["payload"];
                part(
                    &mut output,
                    "c:",
                    json!({
                        "toolCallId":payload["toolCallId"],
                        "argsTextDelta":payload["argsTextDelta"]
                    }),
                )?;
            }
            Some("tool-call") => {
                let payload = &event["payload"];
                part(
                    &mut output,
                    "9:",
                    json!({
                        "toolCallId":payload["toolCallId"],
                        "toolName":payload["toolName"],
                        "args":payload["args"]
                    }),
                )?;
            }
            Some("tool-result") => {
                let payload = &event["payload"];
                let result = if payload["state"] == "output-error" {
                    json!({"errorText":payload.get("errorText").unwrap_or(&payload["result"])})
                } else if payload["state"] == "output-denied" {
                    json!({"errorText":"Tool call was denied."})
                } else if payload["state"] == "output-unknown" {
                    json!({"errorText":"Tool call is in an unknown state."})
                } else {
                    payload.get("result").unwrap_or(&Value::Null).clone()
                };
                part(
                    &mut output,
                    "a:",
                    json!({
                        "toolCallId":payload["toolCallId"],
                        "result":result
                    }),
                )?;
            }
            Some("text-start" | "text-end" | "start" | "abort") => {}
            Some("step-start") => {
                part(
                    &mut output,
                    "f:",
                    json!({"messageId":event["payload"]["messageId"]}),
                )?;
            }
            Some("tool-call-input-streaming-end") => {}
            Some(kind) if kind.starts_with("data-") => {
                let signal = json!({
                    "type":kind,
                    "data":event.get("data").unwrap_or(&Value::Null),
                    "transient":event.get("transient").unwrap_or(&Value::Null)
                });
                part(&mut output, "2:", json!([signal]))?;
            }
            Some("reasoning") => {
                part(
                    &mut output,
                    "g:",
                    event["payload"]["text"].as_str().unwrap_or_default(),
                )?;
            }
            Some("redacted-reasoning") => {
                part(&mut output, "i:", json!({"data":event["payload"]["data"]}))?;
            }
            Some("reasoning-signature") => {
                part(
                    &mut output,
                    "j:",
                    json!({"signature":event["payload"]["signature"]}),
                )?;
            }
            Some("file") => {
                part(
                    &mut output,
                    "k:",
                    json!({
                        "data":event["payload"]["data"],
                        "mimeType":event["payload"]["mimeType"]
                    }),
                )?;
            }
            Some("source") => {
                part(&mut output, "h:", event["payload"].clone())?;
            }
            Some("source-url" | "source-document") => {
                let mut source = event["payload"].clone();
                source["sourceType"] = json!(if event["type"] == "source-url" {
                    "url"
                } else {
                    "document"
                });
                part(&mut output, "h:", source)?;
            }
            Some("error") => part(
                &mut output,
                "3:",
                "An error occurred while processing your request.",
            )?,
            Some("step-finish" | "finish") => {
                let payload = &event["payload"];
                let final_message = event["type"] == "finish";
                let output_payload = finish_payload(payload, final_message);
                part(
                    &mut output,
                    if final_message { "d:" } else { "e:" },
                    output_payload,
                )?;
            }
            _ => {}
        }
    }
    Ok(output)
}
fn part(
    output: &mut String,
    prefix: &str,
    value: impl serde::Serialize,
) -> Result<(), serde_json::Error> {
    output.push_str(prefix);
    output.push_str(&serde_json::to_string(&value)?);
    output.push('\n');
    Ok(())
}
fn finish_payload(payload: &Value, final_message: bool) -> Value {
    let mut finish_reason = payload["stepResult"]["reason"]
        .as_str()
        .filter(|reason| *reason != "model_finished")
        .or_else(|| {
            payload["output"]["steps"]
                .as_array()
                .and_then(|steps| steps.last())
                .and_then(|step| step["finishReason"].as_str())
        })
        .unwrap_or("stop")
        .to_owned();
    if payload["stepResult"]["reason"] == "error" {
        finish_reason = "error".to_owned();
    }
    match finish_reason.as_str() {
        "model_finished" | "tool-calls" | "completed" => finish_reason = "stop".to_owned(),
        "tool-calls-exhausted" => finish_reason = "error".to_owned(),
        _ => {}
    }
    let output = &payload["output"];
    let usage = if final_message {
        legacy_usage(&output["usage"])
    } else {
        legacy_usage(
            output["steps"]
                .as_array()
                .and_then(|steps| steps.last())
                .and_then(|step| step.get("usage"))
                .unwrap_or(&output["usage"]),
        )
    };
    let mut result = json!({"finishReason":finish_reason,"usage":usage});
    if !final_message {
        result["isContinued"] = payload["stepResult"]["isContinued"]
            .as_bool()
            .unwrap_or(false)
            .into();
    }
    result
}

fn legacy_usage(usage: &Value) -> Value {
    let mut legacy = json!({});
    for (source, target) in [
        ("inputTokens", "promptTokens"),
        ("outputTokens", "completionTokens"),
    ] {
        if let Some(value) = usage.get(source) {
            legacy[target] = value.clone();
        }
    }
    legacy
}
