use serde_json::{Value, json};

pub fn anthropic_usage_update(usage: &Value) -> Value {
    let mut normalized = Value::Object(Default::default());
    let copy = |target: &mut Value, field: &str, source: &Value, key: &str| {
        if let Some(value) = source.get(key).filter(|value| value.is_number()) {
            target[field] = value.clone();
        }
    };
    copy(&mut normalized, "promptTokens", usage, "input_tokens");
    copy(&mut normalized, "completionTokens", usage, "output_tokens");
    copy(&mut normalized, "totalTokens", usage, "total_tokens");
    copy(
        &mut normalized,
        "cachedInputTokens",
        usage,
        "cache_read_input_tokens",
    );
    copy(
        &mut normalized,
        "cacheCreationInputTokens",
        usage,
        "cache_creation_input_tokens",
    );
    copy(
        &mut normalized,
        "reasoningTokens",
        usage,
        "reasoning_tokens",
    );
    let raw = json!({"anthropic": usage});
    normalized["raw"] = raw.clone();
    let mut total = normalized.clone();
    if total.get("cacheCreationInputTokens").is_none() && total.get("promptTokens").is_some() {
        total["cacheCreationInputTokens"] = 0.into();
    }
    json!({"type": "usage_update", "usage": normalized, "total": total})
}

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
