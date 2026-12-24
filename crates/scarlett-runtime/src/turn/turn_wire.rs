use std::collections::BTreeMap;

use rig_core::completion::CompletionRequest;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::{AnthropicConfig, Messages, ToolInputStreaming};
use rig_core::wire::{Body, Encoded, Mode, Wire};
use serde_json::{Map, Value};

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
