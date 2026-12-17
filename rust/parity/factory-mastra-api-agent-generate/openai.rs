use super::completion::provider_headers;
use super::openai_diagnostic as diagnostic;
use super::request::{Turn, stored_message};
use super::stream::StreamContext;
use super::usage::usage;
use super::STABLE_UUID;
use axum::http::HeaderMap;
use serde_json::{Value, json};

pub(in super::super) use factory_turn::responses_wire::output_text;

pub(super) fn generate_body(
    model_id: &str,
    request: &Value,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
    run_id: &str,
) -> Value {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = usage(provider_response);
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"openai"});
    let provider_meta = json!({"openai":{"responseId":response_id}});
    let request_data = json!({"body":request});
    let prior = turns
        .iter()
        .rev()
        .find(|turn| turn.role != "system")
        .filter(|turn| turn.role == "assistant")
        .map(|turn| turn.text());
    let prior_at = timestamp - 1;
    let with_prior = |prior_part: fn(&str, i64) -> Value, own: Value| -> Vec<Value> {
        prior
            .as_deref()
            .map(|text| prior_part(text, prior_at))
            .into_iter()
            .chain([own])
            .collect()
    };
    let ai_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":at}}}),
        json!({"type":"text","text":text,"providerOptions":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}),
    );
    let ui_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":at}}}),
        json!({"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}),
    );
    let db_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"createdAt":at}),
        json!({"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id}},"createdAt":timestamp}),
    );
    let response_data = json!({
        "id":response_id,
        "modelId":model_id,
        "modelMetadata":model_meta,
        "timestamp":created_at,
        "headers":provider_headers(response_headers),
        "body":provider_response,
        "messages":[{"role":"assistant","content":ai_parts}],
        "uiMessages":[{"id":STABLE_UUID,"role":"assistant","metadata":{"modelId":model_id,"provider":"openai","createdAt":timestamp},"parts":ui_parts}],
        "dbMessages":[{"id":STABLE_UUID,"role":"assistant","content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":"openai"}},"createdAt":created_at}]
    });
    let step = json!({
        "stepType":"initial",
        "content":ai_parts,
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":"stop",
        "providerMetadata":provider_meta,"reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":usage,"warnings":[],"request":request_data,"response":response_data
    });
    let mut messages: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| stored_message(turn, timestamp - 1))
        .collect();
    if prior.is_some() {
        messages.pop();
    }
    messages.push(json!({
        "id":STABLE_UUID,
        "role":"assistant",
        "createdAt":timestamp,
        "content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":"openai"}}
    }));
    json!({
        "files":[],"finishReason":"stop","messages":messages,
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":[],
        "request":request_data,"response":response_data,"runId":run_id,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usedFallbackValue":false,"usage":usage,"warnings":[]
    })
}

pub(super) fn stream_payload(ctx: &StreamContext, provider_response: &Value) -> Value {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let raw_reason = provider_response
        .pointer("/incomplete_details/reason")
        .and_then(Value::as_str);
    let reason = match raw_reason {
        Some("max_output_tokens") => "length",
        Some("content_filter") => "content-filter",
        Some(_) => "other",
        None => "stop",
    };
    stream_step(
        ctx,
        response_id,
        text,
        Some((item_id, usage(provider_response))),
        reason,
        raw_reason,
    )
}

pub(super) fn failed_stream_payload(ctx: &StreamContext, response_id: &str, text: &str) -> Value {
    stream_step(ctx, response_id, text, None, "error", None)
}

fn stream_step(
    ctx: &StreamContext,
    response_id: &str,
    text: &str,
    success: Option<(&str, Value)>,
    reason: &str,
    raw_reason: Option<&str>,
) -> Value {
    let mut step_result = json!({"reason":reason,"isContinued":false});
    if let Some(raw_reason) = raw_reason {
        step_result["rawReason"] = json!(raw_reason);
    }
    let provider_metadata = success
        .as_ref()
        .map(|_| json!({"openai":{"responseId":response_id}}));
    let (output, non_user) =
        stream_output(ctx, response_id, text, success, provider_metadata.as_ref());
    let model_metadata =
        json!({"modelId":ctx.model_id,"modelVersion":"v2","modelProvider":"openai"});
    let messages = ctx.messages(&non_user);
    let mut metadata = json!({});
    if let Some(provider_metadata) = provider_metadata {
        metadata["providerMetadata"] = provider_metadata;
    }
    metadata["id"] = json!(response_id);
    metadata["timestamp"] = json!(ctx.timestamp_string);
    metadata["modelId"] = json!(ctx.model_id);
    metadata["headers"] = ctx.provider_headers.clone();
    metadata["modelMetadata"] = model_metadata;
    json!({
        "messageId":STABLE_UUID,
        "stepResult":step_result,
        "metadata":metadata,
        "output":output,
        "messages":messages,
        "processorRetryCount":0
    })
}

fn stream_output(
    ctx: &StreamContext,
    response_id: &str,
    text: &str,
    success: Option<(&str, Value)>,
    provider_metadata: Option<&Value>,
) -> (Value, Vec<Value>) {
    let (item_id, usage) =
        success.map_or_else(|| (None, json!({})), |(id, usage)| (Some(id), usage));
    let mut content = Vec::new();
    if !text.is_empty() || item_id.is_some() {
        let mut provider_options = json!({});
        if let Some(item_id) = item_id {
            provider_options["openai"] = json!({"itemId":item_id});
        }
        provider_options["mastra"] = json!({"createdAt":ctx.timestamp});
        let text_part = json!({"type":"text","text":text,"providerOptions":provider_options});
        content.push(text_part);
    }
    let non_user = if content.is_empty() {
        vec![]
    } else {
        vec![json!({"role":"assistant","content":content})]
    };
    let response_data = json!({
        "id":response_id,
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "headers":ctx.provider_headers,
        "messages":non_user
    });
    let mut step = json!({"content":content,"usage":usage,"warnings":[],"response":response_data});
    if let Some(metadata) = provider_metadata {
        step["providerMetadata"] = metadata.clone();
    } else {
        step["finishReason"] = json!("error");
    }
    (
        json!({"text":text,"toolCalls":[],"usage":usage,"steps":[step]}),
        non_user,
    )
}

pub(super) struct FailedEvent {
    pub(super) payload: Value,
    pub(super) retryable: bool,
}

impl FailedEvent {
    pub(super) fn from_frame(frame: Value) -> Option<Self> {
        match frame["type"].as_str() {
            Some("response.failed") if diagnostic::failed(&frame) => Self::response_failure(&frame),
            Some("error") if diagnostic::nested_error(&frame) => {
                let error = project_fields(&frame["error"], &["type", "code", "message", "param"]);
                let data = json!({"type":"error","sequence_number":frame["sequence_number"],"error":error});
                Some(Self::provider_error(&error, error["type"].as_str()?, data))
            }
            Some("error") if diagnostic::flat_error(&frame) => {
                let data = project_fields(
                    &frame,
                    &["type", "sequence_number", "code", "message", "param"],
                );
                Some(Self::provider_error(&frame, "error", data))
            }
            _ => Some(Self {
                payload: diagnostic::invalid_terminal(frame),
                retryable: false,
            }),
        }
    }

    fn response_failure(frame: &Value) -> Option<Self> {
        let response = &frame["response"];
        let error = &response["error"];
        error.as_object()?;
        let mut body = project_fields(response, &["incomplete_details", "service_tier"]);
        if let Some(details) = response["incomplete_details"].as_object() {
            body["incomplete_details"] = json!({"reason":details.get("reason")});
        }
        body["error"] = project_fields(error, &["code", "message"]);
        let data = json!({"type":"response.failed","sequence_number":frame["sequence_number"],"response":body});
        Some(Self::provider_error(error, "response.failed", data))
    }

    fn provider_error(error: &Value, kind: &str, data: Value) -> Self {
        let code = error["code"].as_str();
        let status = failure_status(code.unwrap_or_default(), kind);
        let retryable = code != Some("insufficient_quota")
            && kind != "insufficient_quota"
            && (matches!(status, 408 | 409 | 429) || status >= 500);
        let mut payload = json!({"type":"error","error":{
            "message":error["message"],"name":"Error","type":kind,
            "statusCode":status,"isRetryable":retryable,"data":data
        }});
        if let Some(code) = code {
            payload["error"]["code"] = json!(code);
        }
        Self { payload, retryable }
    }
}

fn project_fields(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter_map(|&key| Some((key.to_owned(), value.get(key)?.clone())))
            .collect(),
    )
}

fn failure_status(code: &str, kind: &str) -> u16 {
    if code.len() == 3
        && code.bytes().all(|byte| byte.is_ascii_digit())
        && let Ok(status @ 400..=599) = code.parse::<u16>()
    {
        return status;
    }
    [
        ("insufficient_quota", 429),
        ("rate_limit", 429),
        ("authentication", 401),
        ("permission", 403),
        ("not_found", 404),
        ("invalid", 400),
        ("bad_request", 400),
        ("context_length", 400),
        ("overload", 503),
        ("timeout", 504),
    ]
    .into_iter()
    .find_map(|(keyword, status)| {
        [code, kind]
            .iter()
            .any(|discriminator| {
                discriminator
                    .as_bytes()
                    .windows(keyword.len())
                    .any(|part| part.eq_ignore_ascii_case(keyword.as_bytes()))
            })
            .then_some(status)
    })
    .unwrap_or(500)
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    fn body(usage: Value) -> Value {
        generate_body(
            "gpt-4o",
            &json!({}),
            &[],
            &json!({
                "id":"resp_1",
                "output":[{"id":"msg_1","content":[{"type":"output_text","text":"hi"}]}],
                "usage":usage
            }),
            &HeaderMap::new(),
            "run_1",
        )
    }

    #[test]
    fn missing_usage_stays_unreported() {
        let body = body(Value::Null);
        assert_eq!(body["usage"], json!({}));
        assert_eq!(body["totalUsage"], json!({}));
    }

    #[test]
    fn measured_zero_usage_stays_reported() {
        let body = body(json!({"input_tokens":0,"output_tokens":0,"total_tokens":0}));
        assert_eq!(body["usage"]["inputTokens"], json!(0));
        assert_eq!(body["usage"]["outputTokens"], json!(0));
        assert_eq!(body["usage"]["totalTokens"], json!(0));
    }

    #[test]
    fn partial_counters_keep_measured_input_and_derived_total() {
        let body = body(json!({"input_tokens":12}));
        assert_eq!(body["usage"]["inputTokens"], json!(12));
        assert_eq!(body["usage"]["outputTokens"], json!(0));
        assert_eq!(body["usage"]["totalTokens"], json!(12));
    }

    #[test]
    fn provider_total_and_raw_details_survive_normalization() {
        let body = body(json!({
            "input_tokens":3,
            "output_tokens":4,
            "total_tokens":100,
            "input_tokens_details":{"cached_tokens":2},
            "output_tokens_details":{"reasoning_tokens":1}
        }));
        let usage = &body["usage"];
        assert_eq!(usage["totalTokens"], json!(100));
        assert_eq!(usage["cachedInputTokens"], json!(2));
        assert_eq!(usage["reasoningTokens"], json!(1));
        assert_eq!(usage["raw"]["raw"]["total_tokens"], json!(100));
    }
}
