//! `usage_update` events built from the Responses API `usage` block and from Messages stream tokens.

use serde_json::{Value, json};

/// Builds `{type: usage_update, usage, total}` from `response.usage`.
pub fn usage_update(usage: &Value) -> Value {
    let input = usage
        .get("input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = usage
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = usage
        .pointer("/input_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = usage
        .pointer("/output_tokens_details/reasoning_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let raw = json!({
        "inputTokens": { "total": input, "noCache": input - cached, "cacheRead": cached },
        "outputTokens": { "total": output, "text": output - reasoning, "reasoning": reasoning },
        "raw": { "input_tokens": input, "output_tokens": output, "total_tokens": total_tokens }
    });
    json!({
        "type": "usage_update",
        "usage": {
            "promptTokens": input,
            "completionTokens": output,
            "totalTokens": total_tokens,
            "reasoningTokens": reasoning,
            "cachedInputTokens": cached,
            "raw": raw
        },
        "total": {
            "promptTokens": input,
            "completionTokens": output,
            "totalTokens": total_tokens,
            "cachedInputTokens": cached,
            "cacheCreationInputTokens": 0,
            "reasoningTokens": reasoning,
            "raw": raw
        }
    })
}

/// Anthropic usage: `usage_update` built from a Messages stream's input and output tokens.
pub fn anthropic_usage_update(input: u64, output: u64) -> Value {
    let total_tokens = input + output;
    let raw = json!({
        "inputTokens": { "total": input, "noCache": input, "cacheRead": 0, "cacheWrite": 0 },
        "outputTokens": { "total": output },
        "raw": { "input_tokens": input, "output_tokens": output }
    });
    json!({
        "type": "usage_update",
        "usage": {
            "promptTokens": input,
            "completionTokens": output,
            "totalTokens": total_tokens,
            "cachedInputTokens": 0,
            "cacheCreationInputTokens": 0,
            "raw": raw
        },
        "total": {
            "promptTokens": input,
            "completionTokens": output,
            "totalTokens": total_tokens,
            "cachedInputTokens": 0,
            "cacheCreationInputTokens": 0,
            "raw": raw
        }
    })
}
