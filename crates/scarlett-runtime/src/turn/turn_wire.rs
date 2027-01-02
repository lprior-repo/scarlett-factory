use std::collections::BTreeMap;

use rig_core::completion::CompletionRequest;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::{AnthropicConfig, Messages, ToolInputStreaming};
use rig_core::wire::{Body, Encoded, Mode, Wire};
use serde_json::{Map, Value, json};

use crate::turn::FactoryError;
use crate::turn::provider::WireRequest;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireKind {
    OpenAi,
    Anthropic,
}

pub const ANTHROPIC_VERSION: &str = "2023-06-01";
pub const TOOLS_BETA: &str = "structured-outputs-2025-11-13";
const TOP_LEVEL_ORDER: [&str; 6] = [
    "model",
    "max_tokens",
    "system",
    "messages",
    "tools",
    "tool_choice",
];

pub(crate) fn anthropic_wire(api_key: &str, has_tools: bool, model: &str) -> Messages {
    let mut client = AnthropicConfig::new(api_key).with_version(ANTHROPIC_VERSION);
    if has_tools {
        client = client.with_beta(TOOLS_BETA);
    }
    client
        .completion(model)
        .with_tool_input_streaming(ToolInputStreaming::Off)
}

pub(crate) fn encode_request(
    wire: &impl Wire<Op = Completion, Payload = Encoded>,
    request: CompletionRequest,
    mode: Mode,
    fixup: impl FnOnce(&mut Value),
) -> Result<WireRequest, FactoryError> {
    let encoded = wire
        .encode(request, mode)
        .map_err(|error| FactoryError::new(error.to_string()))?;
    let (parts, body) = encoded.request.into_parts();
    let Body::Bytes(bytes) = body else {
        return Err(FactoryError::new("request has a multipart body"));
    };
    let mut body: Value =
        serde_json::from_slice(&bytes).map_err(|error| FactoryError::new(error.to_string()))?;
    fixup(&mut body);
    let body = order_top_level(body);

    let headers = parts
        .headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect::<BTreeMap<_, _>>();
    Ok(WireRequest {
        path: parts.uri.path().to_owned(),
        headers,
        body,
    })
}

fn order_top_level(body: Value) -> Value {
    let Value::Object(mut fields) = body else {
        return body;
    };
    let mut ordered = Map::new();
    for key in TOP_LEVEL_ORDER {
        if let Some(value) = fields.remove(key) {
            ordered.insert(key.to_owned(), value);
        }
    }
    ordered.extend(fields);
    Value::Object(ordered)
}

/// Minimum combined byte length of static system instructions before attaching
/// provider prompt-caching metadata, avoiding cache-write noise on short
/// one-off prompts below provider caching thresholds.
pub(crate) const STATIC_SYSTEM_CACHE_MIN_BYTES: usize = 2_048;

/// Attaches Anthropic ephemeral `cache_control` to the last `system` text block
/// when the combined static system text meets [`STATIC_SYSTEM_CACHE_MIN_BYTES`].
pub(crate) fn attach_anthropic_system_cache(body: &mut Value) {
    let Some(blocks) = body.get_mut("system").and_then(Value::as_array_mut) else {
        return;
    };
    let total_bytes: usize = blocks
        .iter()
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .map(str::len)
        .sum();
    if total_bytes < STATIC_SYSTEM_CACHE_MIN_BYTES {
        return;
    }
    if let Some(last) = blocks.last_mut().and_then(Value::as_object_mut) {
        last.entry("cache_control")
            .or_insert_with(|| json!({"type": "ephemeral"}));
    }
}

/// Computes a deterministic OpenAI `prompt_cache_key` (<= 64 chars) when the
/// combined static system prefix meets [`STATIC_SYSTEM_CACHE_MIN_BYTES`].
pub(crate) fn static_system_cache_key<'a>(
    namespace: &str,
    parts: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let mut hasher = blake3::Hasher::new();
    let mut total_bytes = 0usize;
    for part in parts {
        total_bytes = total_bytes.saturating_add(part.len());
        let length = match u64::try_from(part.len()) {
            Ok(length) => length,
            Err(_) => return None,
        };
        hasher.update(&length.to_be_bytes());
        hasher.update(part.as_bytes());
    }
    if total_bytes < STATIC_SYSTEM_CACHE_MIN_BYTES {
        return None;
    }
    let hex = hasher.finalize().to_hex();
    let prefix = hex.get(..32)?;
    Some(format!("{namespace}-{prefix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_system_cache_marks_only_last_block_at_threshold() {
        let short = "s".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES - 1);
        let mut short_body = json!({
            "system": [{"type": "text", "text": short}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}]
        });
        attach_anthropic_system_cache(&mut short_body);
        assert!(short_body["system"][0].get("cache_control").is_none());

        let half = "s".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES / 2);
        let mut long_body = json!({
            "system": [
                {"type": "text", "text": half},
                {"type": "text", "text": half},
            ],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "hi"}]}]
        });
        attach_anthropic_system_cache(&mut long_body);
        assert!(long_body["system"][0].get("cache_control").is_none());
        assert_eq!(
            long_body["system"][1]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert!(
            long_body["messages"][0]["content"][0]
                .get("cache_control")
                .is_none()
        );
    }

    #[test]
    fn static_system_cache_key_is_deterministic_and_bounded() {
        let short = "x".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES - 1);
        assert_eq!(
            static_system_cache_key("scarlett-text", [short.as_str()]),
            None
        );

        let long = "x".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES);
        let key_a = static_system_cache_key("scarlett-structured", [long.as_str()])
            .expect("long system prompt must produce a cache key");
        let key_b = static_system_cache_key("scarlett-structured", [long.as_str()])
            .expect("long system prompt must produce a cache key");
        assert_eq!(key_a, key_b);
        assert!(key_a.starts_with("scarlett-structured-"));
        assert!(
            key_a.len() <= 64,
            "OpenAI prompt_cache_key limit is 64 chars"
        );

        let different = "y".repeat(STATIC_SYSTEM_CACHE_MIN_BYTES);
        let key_c = static_system_cache_key("scarlett-structured", [different.as_str()])
            .expect("different long prompt must produce a cache key");
        assert_ne!(key_a, key_c);
    }
}
