use serde_json::{Value, json};

pub(super) fn anthropic_usage(response: &Value) -> Value {
    let raw = &response["usage"];
    if !has_counts(
        raw,
        &[
            "input_tokens",
            "output_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ],
    ) {
        return json!({});
    }
    let no_cache = js_count(&raw["input_tokens"]);
    let output = js_count(&raw["output_tokens"]);
    let cache_read = js_count(&raw["cache_read_input_tokens"]);
    let cache_write = js_count(&raw["cache_creation_input_tokens"]);
    let total_input = (no_cache + cache_write) + cache_read;
    json!({
        "cacheCreationInputTokens":js_number(cache_write),
        "cachedInputTokens":js_number(cache_read),
        "inputTokens":js_number(total_input),
        "outputTokens":js_number(output),
        "raw":{
            "inputTokens":{"cacheRead":js_number(cache_read),"cacheWrite":js_number(cache_write),"noCache":js_number(no_cache),"total":js_number(total_input)},
            "outputTokens":{"total":js_number(output)},
            "raw":raw
        },
        "totalTokens":js_number(total_input + output)
    })
}

pub(super) fn usage(response: &Value) -> Value {
    openai_usage(
        response,
        "input_tokens",
        "output_tokens",
        Some(("input_tokens_details", "output_tokens_details")),
    )
}

pub(super) fn chat_usage(chat: super::ChatProvider, response: &Value) -> Value {
    let details = (!matches!(
        chat,
        super::ChatProvider::Groq | super::ChatProvider::Mistral
    ))
    .then_some(("prompt_tokens_details", "completion_tokens_details"));
    openai_usage(response, "prompt_tokens", "completion_tokens", details)
}

fn openai_usage(
    response: &Value,
    input_key: &str,
    output_key: &str,
    details: Option<(&str, &str)>,
) -> Value {
    let raw = &response["usage"];
    if !has_counts(raw, &[input_key, output_key, "total_tokens"]) {
        return json!({});
    }
    let input = js_count(&raw[input_key]);
    let output = js_count(&raw[output_key]);
    let total = raw["total_tokens"].as_f64().unwrap_or(input + output);
    let mut result = json!({
        "inputTokens":js_number(input),
        "outputTokens":js_number(output),
        "totalTokens":js_number(total),
        "raw":{
            "inputTokens":{"total":js_number(input),"noCache":js_number(input)},
            "outputTokens":{"total":js_number(output),"text":js_number(output)},
            "raw":raw
        }
    });
    if let Some((input_details, output_details)) = details {
        let cached = js_count(&raw[input_details]["cached_tokens"]);
        let reasoning = js_count(&raw[output_details]["reasoning_tokens"]);
        result["cachedInputTokens"] = js_number(cached);
        result["reasoningTokens"] = js_number(reasoning);
        result["raw"]["inputTokens"]["cacheRead"] = js_number(cached);
        result["raw"]["inputTokens"]["noCache"] = js_number(input - cached);
        result["raw"]["outputTokens"]["reasoning"] = js_number(reasoning);
        result["raw"]["outputTokens"]["text"] = js_number(output - reasoning);
    }
    result
}

fn has_counts(raw: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| raw[key].is_number())
}

pub(in crate::units) fn sum_usage(previous: &Value, current: &Value) -> Value {
    let mut total = current.clone();
    if previous.is_object() && total.is_object() {
        for name in scarlett_runtime::stream::run_audit::USAGE_FIELDS
            .into_iter()
            .chain(["inputTokens", "outputTokens"])
        {
            if let Some(prior) = previous[name].as_f64() {
                total[name] = js_number(prior + js_count(&current[name]));
            }
        }
    }
    total
}

pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn js_count(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

fn js_number(value: f64) -> Value {
    if value.fract() == 0.0
        && value.abs() < 1e21
        && let Ok(integer) = serde_json::from_str::<Value>(&format!("{value:.0}"))
    {
        return integer;
    }
    json!(value)
}

pub(super) fn js_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            let big = number.as_u64().is_some_and(|n| n > MAX_SAFE_INTEGER)
                || number
                    .as_i64()
                    .is_some_and(|n| n.unsigned_abs() > MAX_SAFE_INTEGER);
            if big {
                let float = number.as_f64().unwrap_or(0.0);
                *value = js_number(float);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(js_numbers),
        Value::Object(map) => map.values_mut().for_each(js_numbers),
        _ => {}
    }
}
