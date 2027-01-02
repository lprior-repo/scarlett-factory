use super::completion::provider_headers;
use super::request::{Turn, stored_message};
use super::stream::StreamContext;
use super::usage::{anthropic_usage, chat_usage};
use super::{AgentProvider, ChatProvider};
use axum::http::HeaderMap;
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

pub(super) use scarlett_runtime::turn::provider_reply::anthropic_content as anthropic_text;

pub(super) fn generated_parts(
    turns: &[Turn<'_>],
    timestamp: i64,
    [ai, ui, db]: [Value; 3],
) -> (bool, [Vec<Value>; 3]) {
    let prior = turns
        .iter()
        .rev()
        .find(|turn| turn.role != "system")
        .filter(|turn| turn.role == "assistant")
        .map(|turn| turn.text());
    let prior_at = timestamp - 1;
    let with_prior = |part: fn(&str, i64) -> Value, own: Value| -> Vec<Value> {
        prior
            .as_deref()
            .map(|text| part(text, prior_at))
            .into_iter()
            .chain([own])
            .collect()
    };
    (
        prior.is_some(),
        [
            with_prior(
                |text, at| json!({"type":"text","text":text,"providerOptions":{"scarlett":{"createdAt":at}}}),
                ai,
            ),
            with_prior(
                |text, at| json!({"type":"text","text":text,"providerMetadata":{"scarlett":{"createdAt":at}}}),
                ui,
            ),
            with_prior(
                |text, at| json!({"type":"text","text":text,"createdAt":at}),
                db,
            ),
        ],
    )
}

pub(super) fn anthropic_provider_metadata(response: &Value) -> Value {
    json!({"anthropic":{
        "usage":response["usage"],
        "cacheCreationInputTokens":response["usage"]["cache_creation_input_tokens"],
        "stopSequence":response["stop_sequence"],
        "iterations":response["usage"]["iterations"],
        "container":response["container"],
        "contextManagement":response["context_management"]
    }})
}

#[allow(clippy::too_many_arguments)]
pub(super) fn generate_body(
    provider: AgentProvider,
    model_id: &str,
    request: &Value,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
    cache_warnings: Vec<Value>,
    run_id: &str,
) -> Result<Value, &'static str> {
    let (text, finish_reason) = match provider {
        AgentProvider::Chat(chat) => chat_text(chat, provider_response)?,
        _ => (anthropic_text(provider_response), "stop"),
    };
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let message_id = uuid::Uuid::new_v4().to_string();
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = result_usage(provider, provider_response);
    let warnings = match provider {
        AgentProvider::Native(WireKind::Anthropic) => anthropic_warnings(model_id, cache_warnings),
        _ => cache_warnings,
    };
    let provider_name = provider.name();
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":provider_name});
    let provider_meta = match provider {
        AgentProvider::Chat(chat) => chat_metadata(chat, provider_response, false),
        AgentProvider::Native(WireKind::Anthropic) => {
            Some(anthropic_provider_metadata(provider_response))
        }
        _ => None,
    };
    let request_data = match provider {
        AgentProvider::Chat(
            ChatProvider::Groq
            | ChatProvider::Together
            | ChatProvider::Cerebras
            | ChatProvider::DeepInfra
            | ChatProvider::Custom,
        ) => json!({"body":request.to_string()}),
        _ => json!({"body":request}),
    };
    let (has_prior, [ai_parts, ui_parts, db_parts]) = generated_parts(
        turns,
        timestamp,
        [
            json!({"type":"text","text":text,"providerOptions":{"scarlett":{"createdAt":timestamp}}}),
            json!({"type":"text","text":text,"providerMetadata":{"scarlett":{"createdAt":timestamp}}}),
            json!({"type":"text","text":text,"createdAt":timestamp}),
        ],
    );
    let response_data = json!({
        "id":response_id,
        "modelId":model_id,
        "modelMetadata":model_meta,
        "timestamp":created_at,
        "headers":provider_headers(response_headers),
        "body":provider_response,
        "messages":[{"role":"assistant","content":ai_parts}],
        "uiMessages":[{"id":message_id,"role":"assistant","metadata":{"modelId":model_id,"provider":provider_name,"createdAt":timestamp},"parts":ui_parts}],
        "dbMessages":[{"id":message_id,"role":"assistant","content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":provider_name}},"createdAt":created_at}]
    });
    let mut step = json!({
        "stepType":"initial",
        "content":ai_parts,
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":finish_reason,
        "reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":usage,"warnings":warnings,"request":request_data,"response":response_data
    });
    if let Some(metadata) = &provider_meta {
        step["providerMetadata"] = metadata.clone();
    }
    let mut messages: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| stored_message(turn, timestamp - 1))
        .collect();
    if has_prior {
        messages.pop();
    }
    messages.push(json!({
        "id":message_id,
        "role":"assistant",
        "createdAt":timestamp,
        "content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":provider_name}}
    }));
    let mut body = json!({
        "files":[],"finishReason":finish_reason,"messages":messages,
        "reasoning":[],"rememberedMessages":[],"request":request_data,
        "response":response_data,"runId":run_id,"sources":[],"steps":[step],
        "text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usedFallbackValue":false,"usage":usage,"warnings":warnings
    });
    if let Some(metadata) = provider_meta {
        body["providerMetadata"] = metadata;
    }
    Ok(body)
}

/// Rewrites a chat or Anthropic text reply as an OpenAI Responses body.
pub(super) fn responses_body(
    provider: AgentProvider,
    response: &Value,
) -> Result<Value, &'static str> {
    let count = |pointer: &str| response.pointer(pointer).and_then(Value::as_u64);
    let (part, reason, usage) = match provider {
        AgentProvider::Chat(chat) => {
            let choice = &response["choices"][0];
            let refusal = choice["message"]["refusal"]
                .as_str()
                .filter(|refusal| !refusal.is_empty());
            let (part, reason) = if let Some(refusal) = refusal {
                (json!({"type":"refusal","refusal":refusal}), "stop")
            } else {
                let (text, reason) = chat_text(chat, response)?;
                (json!({"type":"output_text","text":text}), reason)
            };
            let usage = json!({
                "input_tokens":count("/usage/prompt_tokens"),
                "output_tokens":count("/usage/completion_tokens"),
                "total_tokens":count("/usage/total_tokens"),
                "input_tokens_details":{
                    "cached_tokens":count("/usage/prompt_tokens_details/cached_tokens")
                },
                "output_tokens_details":{
                    "reasoning_tokens":count("/usage/completion_tokens_details/reasoning_tokens")
                },
            });
            (part, reason, usage)
        }
        AgentProvider::Native(_) => {
            let reason = stream_finish_reason(
                provider,
                response["stop_reason"].as_str().unwrap_or("end_turn"),
            );
            let cached = count("/usage/cache_read_input_tokens");
            let output = count("/usage/output_tokens");
            // Anthropic counts cached input apart from `input_tokens`.
            let input = count("/usage/input_tokens").map(|input| {
                input
                    + cached.unwrap_or(0)
                    + count("/usage/cache_creation_input_tokens").unwrap_or(0)
            });
            let usage = json!({
                "input_tokens":input,
                "output_tokens":output,
                "total_tokens":input.zip(output).map(|(input, output)| input + output),
                "input_tokens_details":{"cached_tokens":cached},
            });
            let text = anthropic_text(response);
            (json!({"type":"output_text","text":text}), reason, usage)
        }
    };
    let incomplete = match reason {
        "length" => Some("max_output_tokens"),
        "content-filter" => Some("content_filter"),
        "tool-calls" => return Err("Invalid JSON response"),
        _ => None,
    };
    let status = if incomplete.is_some() {
        "incomplete"
    } else {
        "completed"
    };
    Ok(json!({
        "id":response["id"],
        "created_at":response["created"],
        "model":response["model"],
        "status":status,
        "incomplete_details":incomplete.map(|reason| json!({"reason":reason})),
        "output":[{"type":"message","role":"assistant","status":status,"content":[part]}],
        "usage":usage,
    }))
}

/// Some servers send an empty `tool_calls` list with every plain text reply.
pub(super) fn has_tool_calls(message: &Value) -> bool {
    let calls = &message["tool_calls"];
    !calls.is_null() && !calls.as_array().is_some_and(Vec::is_empty)
}

fn chat_text(chat: ChatProvider, response: &Value) -> Result<(String, &'static str), &'static str> {
    const INVALID: &str = "Invalid JSON response";
    let choice = &response["choices"][0];
    let message = &choice["message"];
    let usage = &response["usage"];
    let required =
        chat == ChatProvider::Mistral || (chat == ChatProvider::OpenRouter && !usage.is_null());
    if (response["object"] != "chat.completion"
        && (chat == ChatProvider::Mistral || !response["object"].is_null()))
        || (message["role"] != "assistant"
            && (matches!(chat, ChatProvider::Mistral | ChatProvider::OpenRouter)
                || !message["role"].is_null()))
        || has_tool_calls(message)
        || !(usage.is_object() || usage.is_null())
        || ["prompt_tokens", "completion_tokens", "total_tokens"]
            .iter()
            .any(|key| !usage[*key].is_number() && (required || !usage[*key].is_null()))
    {
        return Err(INVALID);
    }
    let text = match &message["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts)
            if matches!(
                chat,
                ChatProvider::Cerebras
                    | ChatProvider::DeepInfra
                    | ChatProvider::Together
                    | ChatProvider::Custom
            ) =>
        {
            let mut text = String::new();
            for part in parts {
                if part["type"] != "text" {
                    return Err(INVALID);
                }
                text.push_str(part["text"].as_str().ok_or(INVALID)?);
            }
            text
        }
        _ => return Err(INVALID),
    };
    let reason = chat_finish_reason(chat, choice["finish_reason"].as_str());
    if reason == "error" {
        return Err(
            r#"Agent stream finished with finishReason "error" (provider reported "insufficient_system_resource") but no error payload was provided"#,
        );
    }
    Ok((text, reason))
}

pub(super) fn anthropic_warnings(model_id: &str, mut warnings: Vec<Value>) -> Vec<Value> {
    if scarlett_runtime::turn::rig_boundary::anthropic_max_output_tokens(model_id).is_some() {
        return warnings;
    }
    let limit = scarlett_runtime::turn::provider_reply::anthropic_output_cap(model_id);
    warnings.insert(0, json!({
        "type":"compatibility",
        "feature":"maxOutputTokens",
        "details":format!(
            "The model \"{model_id}\" is unknown. The max output tokens have been limited to {limit}. Set maxOutputTokens explicitly to override this limit."
        )
    }));
    warnings
}

pub(super) fn stream_payload(
    provider: AgentProvider,
    ctx: &StreamContext,
    provider_response: &Value,
    text: &str,
) -> Value {
    let response_id = provider_response["id"]
        .as_str()
        .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_owned);
    let terminal = match provider {
        AgentProvider::Chat(_) => provider_response["choices"][0]["finish_reason"].as_str(),
        _ => provider_response["stop_reason"].as_str(),
    };
    let usage = result_usage(provider, provider_response);
    let model_provider = provider.name();
    let model_metadata =
        json!({"modelId":ctx.model_id,"modelVersion":"v2","modelProvider":model_provider});
    let content: Vec<Value> = if text.is_empty() {
        Vec::new()
    } else {
        vec![
            json!({"type":"text","text":text,"providerOptions":{"scarlett":{"createdAt":ctx.timestamp}}}),
        ]
    };
    let assistant_messages: Vec<Value> = if content.is_empty() {
        Vec::new()
    } else {
        vec![json!({"role":"assistant","content":content})]
    };
    let mut response_data = json!({
        "id":response_id.as_str(),
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "headers":ctx.provider_headers,
        "messages":assistant_messages
    });
    let older_data = terminal.is_none() && !matches!(provider, AgentProvider::Chat(_));
    if older_data {
        response_data["modelVersion"] = json!("v2");
        response_data["modelProvider"] = json!(model_provider);
    }
    let mut output_step = json!({
        "content":content,
        "usage":usage,
        "warnings":[],
        "response":response_data
    });
    let mut step_result = json!({});
    let provider_metadata = match (provider, terminal) {
        (AgentProvider::Chat(chat), _) => chat_metadata(chat, provider_response, true),
        (AgentProvider::Native(WireKind::Anthropic), Some(_)) => {
            Some(anthropic_provider_metadata(provider_response))
        }
        _ => None,
    };
    if let Some(reason) = terminal {
        step_result["reason"] = json!(stream_finish_reason(provider, reason));
        step_result["rawReason"] = json!(reason);
    } else if !older_data {
        step_result["reason"] = json!("other");
    }
    if provider == AgentProvider::Chat(ChatProvider::OpenRouter) {
        step_result["warnings"] = json!([]);
    }
    step_result["isContinued"] = false.into();
    if let Some(metadata) = &provider_metadata {
        output_step["providerMetadata"] = metadata.clone();
    }
    let output = json!({
        "text":text,
        "toolCalls":[],
        "usage":usage,
        "steps":[output_step]
    });
    let messages = ctx.messages(&assistant_messages);
    let mut metadata = json!({
        "id":response_id.as_str(),
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "headers":ctx.provider_headers,
        "modelMetadata":model_metadata
    });
    if let Some(value) = provider_metadata {
        if matches!(provider, AgentProvider::Chat(_))
            && let Some(fields) = metadata.as_object_mut()
        {
            fields.shift_insert(0, "providerMetadata".to_owned(), value);
        } else {
            metadata["providerMetadata"] = value;
        }
    } else if older_data {
        metadata["modelVersion"] = json!("v2");
        metadata["modelProvider"] = json!(model_provider);
    }
    json!({
        "messageId":ctx.message_id,
        "stepResult":step_result,
        "metadata":metadata,
        "output":output,
        "messages":messages,
        "processorRetryCount":0
    })
}

fn result_usage(provider: AgentProvider, response: &Value) -> Value {
    match provider {
        AgentProvider::Chat(_) if response["usage"].is_null() => {
            json!({"raw":{"inputTokens":{},"outputTokens":{}}})
        }
        AgentProvider::Chat(chat) => chat_usage(chat, response),
        _ => anthropic_usage(response),
    }
}

fn chat_metadata(chat: ChatProvider, response: &Value, stream: bool) -> Option<Value> {
    let usage = &response["usage"];
    let metadata = match chat {
        ChatProvider::Mistral | ChatProvider::Groq => return None,
        ChatProvider::DeepSeek if stream => json!({
            "responseObject":"chat.completion.chunk","choiceIndex":0,"messageRole":"assistant"
        }),
        ChatProvider::DeepSeek => {
            let choice = &response["choices"][0];
            let mut result = json!({});
            for (key, value) in [
                ("responseObject", &response["object"]),
                ("choiceIndex", &choice["index"]),
                ("messageRole", &choice["message"]["role"]),
            ] {
                if !value.is_null() {
                    result[key] = value.clone();
                }
            }
            result
        }
        ChatProvider::OpenRouter => {
            let mut result = json!({"usage":{},"reasoning_details":[]});
            if !stream {
                result["provider"] = json!(response["provider"].as_str().unwrap_or_default());
            }
            for (field, key) in [
                ("prompt_tokens", "promptTokens"),
                ("completion_tokens", "completionTokens"),
                ("total_tokens", "totalTokens"),
            ] {
                if let Some(value) = usage.get(field) {
                    result["usage"][key] = value.clone();
                } else if !stream && !usage.is_null() {
                    result["usage"][key] = json!(0);
                }
            }
            result
        }
        _ => json!({}),
    };
    Some(json!({(chat.name()):metadata}))
}

fn stream_finish_reason(provider: AgentProvider, reason: &str) -> &'static str {
    match provider {
        AgentProvider::Chat(chat) => chat_finish_reason(chat, Some(reason)),
        _ => match reason {
            "end_turn" | "stop_sequence" => "stop",
            "max_tokens" | "model_context_window_exceeded" => "length",
            "tool_use" => "tool-calls",
            "refusal" => "content-filter",
            _ => "other",
        },
    }
}

fn chat_finish_reason(chat: ChatProvider, reason: Option<&str>) -> &'static str {
    match reason {
        Some("stop") => "stop",
        Some("length") => "length",
        Some("model_length") if chat == ChatProvider::Mistral => "length",
        Some("tool_calls") => "tool-calls",
        _ if chat == ChatProvider::Mistral => "unknown",
        Some("content_filter") => "content-filter",
        Some("function_call") if chat != ChatProvider::DeepSeek => "tool-calls",
        Some("insufficient_system_resource") if chat == ChatProvider::DeepSeek => "error",
        _ => "other",
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    fn chat_body(provider: AgentProvider, usage: Value) -> Value {
        generate_body(
            provider,
            "model",
            &json!({}),
            &[],
            &json!({
                "object":"chat.completion",
                "id":"cmpl_1",
                "choices":[{"index":0,"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],
                "usage":usage
            }),
            &HeaderMap::new(),
            vec![],
            "run_1",
        )
        .expect("valid chat fixture")
    }

    fn anthropic_body(response: Value) -> Value {
        generate_body(
            AgentProvider::Native(WireKind::Anthropic),
            "claude-sonnet-4-5",
            &json!({}),
            &[],
            &response,
            &HeaderMap::new(),
            vec![],
            "run_1",
        )
        .expect("valid anthropic fixture")
    }

    #[test]
    fn openrouter_without_usage_stays_unreported() {
        let body = chat_body(AgentProvider::Chat(ChatProvider::OpenRouter), Value::Null);
        let usage = &body["usage"];
        assert!(usage["inputTokens"].is_null());
        assert!(usage["outputTokens"].is_null());
        assert!(usage["totalTokens"].is_null());
        assert_eq!(body["totalUsage"], body["usage"]);
    }

    #[test]
    fn empty_usage_object_stays_unreported() {
        let body = chat_body(AgentProvider::Chat(ChatProvider::Together), json!({}));
        assert_eq!(body["usage"], json!({}));
    }

    #[test]
    fn partial_counters_and_provider_total_survive() {
        let body = chat_body(
            AgentProvider::Chat(ChatProvider::OpenRouter),
            json!({"prompt_tokens":10,"completion_tokens":5,"total_tokens":99}),
        );
        let usage = &body["usage"];
        assert_eq!(usage["inputTokens"], json!(10));
        assert_eq!(usage["outputTokens"], json!(5));
        assert_eq!(usage["totalTokens"], json!(99));
        assert_eq!(usage["raw"]["raw"]["total_tokens"], json!(99));
    }

    #[test]
    fn anthropic_missing_usage_stays_unreported() {
        let body = anthropic_body(json!({
            "id":"msg_1","content":[],"usage":Value::Null,"stop_reason":"end_turn"
        }));
        assert_eq!(body["usage"], json!({}));
    }

    #[test]
    fn anthropic_measured_zero_usage_stays_reported() {
        let body = anthropic_body(json!({
            "id":"msg_1",
            "content":[{"type":"text","text":"hi"}],
            "usage":{"input_tokens":0,"output_tokens":0},
            "stop_reason":"end_turn"
        }));
        assert_eq!(body["usage"]["inputTokens"], json!(0));
        assert_eq!(body["usage"]["totalTokens"], json!(0));
    }
}
