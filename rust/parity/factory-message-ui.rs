//! AI SDK v4 UI messages built from stored Mastra messages, matching `MessageList`'s AIV4 adapter.
//!
//! File parts become attachments, tool parts take their display transforms, and non-user signals
//! become data parts that merge into a neighbouring assistant message.

use reqwest::Url;
use serde_json::{Map, Value, json};

const OCTET_STREAM: &str = "application/octet-stream";
static NULL: Value = Value::Null;

pub(super) fn to_aiv4_ui_messages(messages: &[Value]) -> Vec<Value> {
    let visible = messages.iter().filter(|message| field(message, "role").as_str() != Some("system"));
    merge_signal_data_parts(visible.map(to_ui_message).collect())
}

fn to_ui_message(message: &Value) -> Value {
    let role = field(message, "role").as_str();
    let content = field(message, "content");
    let raw = raw_parts(content);
    let (mut parts, attachments) = convert_parts(content, raw);
    if parts.is_empty() && !attachments.is_empty() {
        parts.push(json!({"type": "text", "text": ""}));
    }
    let content_string = content_string(content, raw);
    let body_content = or_content(content, content_string.as_ref());
    let is_signal = role == Some("signal");
    let user_signal = is_signal && is_user_signal(signal_type(message).as_deref());
    let single_text = matches!(
        content.get("content").and_then(Value::as_array).map(Vec::as_slice),
        Some([only]) if part_type(only) == Some("text")
    );

    let (role_out, content_out, parts_out) = match role {
        Some("assistant") => (
            json!("assistant"),
            if single_text { content_string } else { body_content },
            parts,
        ),
        Some("signal") if !user_signal => (
            json!("system"),
            Some(json!("")),
            vec![signal_data_part(message, body_content)],
        ),
        Some("signal") => (json!("user"), body_content, parts),
        _ => (field(message, "role").clone(), body_content, parts),
    };

    let mut out = Map::new();
    out.insert("id".to_owned(), field(message, "id").clone());
    out.insert("role".to_owned(), role_out);
    insert_opt(&mut out, "content", content_out);
    out.insert("createdAt".to_owned(), field(message, "createdAt").clone());
    out.insert("parts".to_owned(), Value::Array(parts_out));
    if role == Some("assistant") {
        insert_opt(&mut out, "toolInvocations", tool_invocations(content, raw));
    } else {
        out.insert(
            "experimental_attachments".to_owned(),
            Value::Array(attachments),
        );
    }
    let metadata = field(content, "metadata");
    if truthy(metadata) {
        out.insert("metadata".to_owned(), metadata.clone());
    }
    Value::Object(out)
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&NULL)
}

fn part_type(part: &Value) -> Option<&str> {
    part.get("type").and_then(Value::as_str)
}

fn state_is(invocation: &Value, state: &str) -> bool {
    invocation.get("state").and_then(Value::as_str) == Some(state)
}

fn role_is(message: &Value, role: &str) -> bool {
    message.get("role").and_then(Value::as_str) == Some(role)
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => !matches!(number.as_f64(), Some(zero) if zero == 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn insert_opt(map: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(value) => map.insert(key.to_owned(), value),
        None => map.remove(key),
    };
}

fn raw_parts(content: &Value) -> &[Value] {
    field(content, "parts")
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `content.content` when non-empty text; otherwise the last text part's text, if any.
fn content_string(content: &Value, raw: &[Value]) -> Option<Value> {
    if let Some(text) = content
        .get("content")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
    {
        return Some(json!(text));
    }
    let mut text = Some(json!(""));
    for part in raw.iter().filter(|part| part_type(part) == Some("text")) {
        text = part.get("text").cloned();
    }
    text
}

/// `content.content || contentString`.
fn or_content(content: &Value, content_string: Option<&Value>) -> Option<Value> {
    let own = field(content, "content");
    if truthy(own) {
        Some(own.clone())
    } else {
        content_string.cloned()
    }
}

fn convert_parts(content: &Value, raw: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let mut attachments = content
        .get("experimental_attachments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut parts = Vec::with_capacity(raw.len());
    for part in raw {
        match part_type(part) {
            Some("file") => attachments.push(file_attachment(part)),
            Some("tool-invocation") if is_pending_call(part) => {}
            Some("tool-invocation") => parts.push(tool_part(part, raw)),
            _ => parts.push(part.clone()),
        }
    }
    (parts, attachments)
}

fn is_pending_call(part: &Value) -> bool {
    part.get("toolInvocation")
        .is_some_and(|invocation| state_is(invocation, "call") || state_is(invocation, "partial-call"))
}

/// The first non-nullish of two fields, as `a ?? b`.
fn pick<'a>(first: &'a Value, second: &'a Value) -> Option<&'a Value> {
    if !first.is_null() {
        Some(first)
    } else if !second.is_null() {
        Some(second)
    } else {
        None
    }
}

fn file_attachment(part: &Value) -> Value {
    let mime = pick(field(part, "mimeType"), field(part, "mediaType"));
    let data = match part.get("data") {
        Some(data) if !data.is_null() => Some(data),
        _ => part.get("url"),
    };
    let url = match data {
        Some(Value::String(text)) => {
            if text.starts_with("data:") || text.starts_with("file-") || is_valid_url(text) {
                text.clone()
            } else {
                format!("data:{};base64,{text}", mime_text(mime))
            }
        }
        Some(other) => js_string(other),
        None => "undefined".to_owned(),
    };
    json!({
        "contentType": mime.cloned().unwrap_or_else(|| json!(OCTET_STREAM)),
        "url": url,
    })
}

fn mime_text(mime: Option<&Value>) -> String {
    match mime {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        Some(other) if truthy(other) => js_string(other),
        _ => OCTET_STREAM.to_owned(),
    }
}

fn is_valid_url(text: &str) -> bool {
    Url::parse(text).is_ok()
        || (text.starts_with("//") && Url::parse(&format!("https:{text}")).is_ok())
}

/// JS `String(value)` for the scalar and array shapes JSON can carry.
fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => whole.to_string(),
            None => number.to_string(),
        },
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| if item.is_null() { String::new() } else { js_string(item) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// The tool-part step index: the number of `step-start` parts before the first part carrying this
/// call id, minus one. Negative means no step precedes it.
fn tool_step(raw: &[Value], call_id: Option<&Value>) -> Option<i64> {
    let mut current: i64 = -1;
    for part in raw {
        match part_type(part) {
            Some("step-start") => current += 1,
            Some("tool-invocation")
                if part.get("toolInvocation").and_then(|inv| inv.get("toolCallId")) == call_id =>
            {
                return Some(current);
            }
            _ => {}
        }
    }
    None
}

fn tool_part(part: &Value, raw: &[Value]) -> Value {
    let Some(invocation) = part.get("toolInvocation").and_then(Value::as_object) else {
        return part.clone();
    };
    let meta = part.get("providerMetadata");
    let denied = invocation.get("state").and_then(Value::as_str) == Some("output-denied");
    let errored = invocation.get("state").and_then(Value::as_str) == Some("output-error");
    let mut out = invocation.clone();
    if denied || errored {
        out.insert("state".to_owned(), json!("result"));
    }
    if errored {
        out.insert("isError".to_owned(), Value::Bool(true));
    }
    let args = display(meta, "input-available", invocation.get("args"));
    insert_opt(&mut out, "args", args);
    if invocation.get("state").and_then(Value::as_str) == Some("result") {
        let inner = display(meta, "error", invocation.get("result"));
        let result = display(meta, "output-available", inner.as_ref());
        insert_opt(&mut out, "result", result);
    } else if denied {
        let reason = invocation
            .get("approval")
            .and_then(|approval| approval.get("reason"))
            .filter(|reason| !reason.is_null())
            .cloned()
            .unwrap_or_else(|| json!("Tool call was not approved by the user"));
        out.insert("result".to_owned(), reason);
    } else if errored {
        insert_opt(&mut out, "result", invocation.get("errorText").cloned());
    }

    let mut tool_invocation = Map::new();
    if let Some(step) = tool_step(raw, invocation.get("toolCallId")).filter(|step| *step >= 0) {
        tool_invocation.insert("step".to_owned(), json!(step));
    }
    tool_invocation.extend(out);
    json!({"type": "tool-invocation", "toolInvocation": tool_invocation})
}

/// `getDisplayTransform`: a `transformed` (or `projected`) payload for the phase, else the fallback.
fn display(meta: Option<&Value>, phase: &str, fallback: Option<&Value>) -> Option<Value> {
    let mastra = meta.map_or(&NULL, |meta| field(meta, "mastra"));
    let transform = field(field(mastra, "toolPayloadTransform"), "display");
    let projection = field(field(mastra, "toolPayloadProjection"), "display");
    let state = pick(field(transform, phase), field(projection, phase));
    if let Some(state) = state.and_then(Value::as_object) {
        if let Some(transformed) = state.get("transformed") {
            return Some(transformed.clone());
        }
        if let Some(projected) = state.get("projected") {
            return Some(projected.clone());
        }
    }
    fallback.cloned()
}

fn provider_metadata<'a>(raw: &'a [Value], call_id: Option<&Value>) -> Option<&'a Value> {
    raw.iter()
        .find(|part| {
            part_type(part) == Some("tool-invocation")
                && part.get("toolInvocation").and_then(|inv| inv.get("toolCallId")) == call_id
        })
        .and_then(|part| part.get("providerMetadata"))
}

fn tool_invocations(content: &Value, raw: &[Value]) -> Option<Value> {
    let invocations = content.get("toolInvocations")?.as_array()?;
    Some(Value::Array(
        invocations
            .iter()
            .filter(|invocation| state_is(invocation, "result"))
            .map(|invocation| {
                let meta = provider_metadata(raw, invocation.get("toolCallId"));
                let mut out = invocation.as_object().cloned().unwrap_or_default();
                insert_opt(
                    &mut out,
                    "args",
                    display(meta, "input-available", invocation.get("args")),
                );
                let inner = display(meta, "error", invocation.get("result"));
                insert_opt(
                    &mut out,
                    "result",
                    display(meta, "output-available", inner.as_ref()),
                );
                Value::Object(out)
            })
            .collect(),
    ))
}

fn is_user_signal(kind: Option<&str>) -> bool {
    matches!(kind, Some("user" | "user-message"))
}

fn signal_object(message: &Value) -> Option<&Map<String, Value>> {
    field(field(message, "content"), "metadata")
        .get("signal")?
        .as_object()
}

/// `signal.type` when a string, else the message's own `type`.
fn signal_type(message: &Value) -> Option<String> {
    signal_object(message)
        .and_then(|signal| signal.get("type"))
        .and_then(Value::as_str)
        .or_else(|| field(message, "type").as_str())
        .map(str::to_owned)
}

fn signal_tag(message: &Value) -> Option<String> {
    if let Some(tag) = signal_object(message)
        .and_then(|signal| signal.get("tagName"))
        .and_then(Value::as_str)
    {
        return Some(tag.to_owned());
    }
    match signal_type(message).as_deref() {
        Some("user") => Some("user".to_owned()),
        Some("reactive") => field(message, "type").as_str().map(str::to_owned),
        Some(other) => Some(other.to_owned()),
        None => None,
    }
}

fn signal_data_part(message: &Value, contents: Option<Value>) -> Value {
    let empty = Map::new();
    let signal = signal_object(message).unwrap_or(&empty);
    let kind = signal_type(message).unwrap_or_else(|| "signal".to_owned());
    let tag = signal_tag(message).unwrap_or_else(|| kind.clone());
    let mut data = Map::new();
    data.insert(
        "id".to_owned(),
        signal
            .get("id")
            .filter(|id| id.is_string())
            .unwrap_or(field(message, "id"))
            .clone(),
    );
    data.insert("type".to_owned(), json!(kind));
    data.insert("tagName".to_owned(), json!(tag));
    let own_contents = signal.get("contents").cloned();
    insert_opt(&mut data, "contents", own_contents.or(contents));
    data.insert(
        "createdAt".to_owned(),
        signal
            .get("createdAt")
            .filter(|created| created.is_string())
            .unwrap_or(field(message, "createdAt"))
            .clone(),
    );
    if let Some(accepted) = signal.get("acceptedAt").filter(|value| value.is_string()) {
        data.insert("acceptedAt".to_owned(), accepted.clone());
    }
    for key in ["attributes", "metadata"] {
        if let Some(object) = signal.get(key).and_then(Value::as_object).filter(|o| !o.is_empty()) {
            data.insert(key.to_owned(), Value::Object(object.clone()));
        }
    }
    json!({"type": "data-signal", "data": Value::Object(data)})
}

fn take_parts(message: &mut Value) -> Vec<Value> {
    message
        .get_mut("parts")
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default()
}

fn set_parts(message: &mut Value, parts: Vec<Value>) {
    if let Value::Object(map) = message {
        map.insert("parts".to_owned(), Value::Array(parts));
    }
}

fn set_role(message: &mut Value, role: &str) {
    if let Value::Object(map) = message {
        map.insert("role".to_owned(), json!(role));
    }
}

fn is_signal_data_message(message: &Value) -> bool {
    role_is(message, "system")
        && message
            .get("parts")
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                !parts.is_empty()
                    && parts
                        .iter()
                        .all(|part| part_type(part).is_some_and(|kind| kind.starts_with("data-")))
            })
}

/// Folds each non-user signal's data parts into an adjacent assistant message: the preceding one
/// first, else the following one, else the signal itself becomes an assistant message.
fn merge_signal_data_parts(messages: Vec<Value>) -> Vec<Value> {
    let mut result: Vec<Value> = Vec::with_capacity(messages.len());
    let mut rest = messages.into_iter().peekable();
    while let Some(mut message) = rest.next() {
        if !is_signal_data_message(&message) {
            result.push(message);
            continue;
        }
        let data_parts = take_parts(&mut message);
        if let Some(prev) = result
            .last_mut()
            .filter(|prev| role_is(prev, "assistant"))
        {
            let mut combined = take_parts(prev);
            combined.extend(data_parts);
            set_parts(prev, combined);
        } else if let Some(next) = rest
            .peek_mut()
            .filter(|next| role_is(next, "assistant"))
        {
            let mut combined = data_parts;
            combined.extend(take_parts(next));
            set_parts(next, combined);
        } else {
            set_parts(&mut message, data_parts);
            set_role(&mut message, "assistant");
            result.push(message);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::to_aiv4_ui_messages;
    use serde_json::Value;

    const RECORDED: &str = include_str!("factory-message-ui-inputs.jsonl");

    #[test]
    fn matches_recorded_message_list_ui_output() -> Result<(), Box<dyn std::error::Error>> {
        let mut checked = 0;
        for line in RECORDED.lines().filter(|line| !line.trim().is_empty()) {
            let case: Value = serde_json::from_str(line)?;
            let name = case.get("name").and_then(Value::as_str).unwrap_or_default();
            let input = case.get("input").and_then(Value::as_array).cloned().unwrap_or_default();
            let expected = case.get("expected").cloned().unwrap_or(Value::Null);
            assert_eq!(
                Value::Array(to_aiv4_ui_messages(&input)),
                expected,
                "case {name}"
            );
            checked += 1;
        }
        assert_eq!(checked, 14);
        Ok(())
    }
}
