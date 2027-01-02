use super::super::request::{Turn, Turns, parse_message_array, provider_request_with_key};
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};

pub(super) fn provider_items(
    kind: WireKind,
    model_id: &str,
    turn: &Turn<'_>,
) -> Option<Vec<Value>> {
    let mut wire =
        provider_request_with_key(kind, model_id, &[], std::slice::from_ref(turn), false, &[], "")
            .ok()?;
    let field = match kind {
        WireKind::OpenAi => "input",
        WireKind::Anthropic => "messages",
    };
    Some(std::mem::take(wire.body[field].as_array_mut()?))
}

pub(super) fn history(kind: WireKind, model_id: &str, content: &Value) -> Option<Vec<Value>> {
    let parts = content["parts"].as_array()?;
    if !parts.iter().any(is_image) {
        return None;
    }
    let message = json!({"role":"user","content":parts});
    let Turns::Native(turns) = parse_message_array(std::slice::from_ref(&message)) else {
        return None;
    };
    provider_items(kind, model_id, turns.first()?)
}

fn is_image(part: &Value) -> bool {
    part["type"] == "file"
        && part["mimeType"]
            .as_str()
            .is_some_and(|mime| mime.starts_with("image/"))
}

pub(super) fn with_timestamp(mut content: Value, created_at: i64) -> Value {
    for part in content["parts"].as_array_mut().into_iter().flatten() {
        part["createdAt"] = created_at.into();
    }
    content
}

pub(super) fn stream_part(part: &Value) -> Option<Value> {
    if !is_image(part) {
        return None;
    }
    Some(json!({
        "type":"file", "mediaType":part["mimeType"], "data":part["data"],
        "providerOptions":{"scarlett":{"createdAt":part["createdAt"]}}
    }))
}
