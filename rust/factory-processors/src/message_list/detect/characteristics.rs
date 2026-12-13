use super::{Detect, TypeDetector, has, has_key, part_type, truthy};
use serde_json::{Map, Value};

fn parts_of(parts: Option<&Value>) -> Detect<Option<&Vec<Value>>> {
    if !truthy(parts) {
        return Ok(None);
    }
    match parts {
        Some(Value::Array(items)) => Ok(Some(items)),
        other => Err(format!("TypeError: parts is not iterable: {other:?}")),
    }
}

fn check_part(part: &Value) -> Detect<()> {
    match part {
        Value::Object(_) | Value::Array(_) => Ok(()),
        other => Err(format!("TypeError: cannot read part {other}")),
    }
}

impl TypeDetector {
    pub fn has_aiv6_ui_message_characteristics(msg: &Map<String, Value>) -> Detect<bool> {
        let Some(parts) = parts_of(msg.get("parts"))? else {
            return Ok(false);
        };
        for part in parts {
            check_part(part)?;
            if matches!(part_type(part), Some("source-document" | "dynamic-tool")) {
                return Ok(true);
            }
            if has(part, "resultProviderMetadata")? {
                return Ok(true);
            }
            if has(part, "toolCallId")?
                && has(part, "state")?
                && matches!(
                    part.get("state").and_then(Value::as_str),
                    Some("approval-requested" | "approval-responded" | "output-denied")
                )
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn has_aiv5_ui_message_characteristics(msg: &Map<String, Value>) -> Detect<bool> {
        const V4_ONLY_FIELDS: [&str; 5] = [
            "toolInvocations",
            "reasoning",
            "experimental_attachments",
            "data",
            "annotations",
        ];
        if V4_ONLY_FIELDS.iter().any(|key| msg.contains_key(*key)) {
            return Ok(false);
        }
        let Some(parts) = parts_of(msg.get("parts"))? else {
            return Ok(false);
        };
        for part in parts {
            check_part(part)?;
            if has(part, "metadata")? {
                return Ok(true);
            }
            if has(part, "toolInvocation")? {
                return Ok(false);
            }
            if has(part, "toolCallId")? {
                return Ok(true);
            }
            match part_type(part) {
                Some("source") => return Ok(false),
                Some("source-url") => return Ok(true),
                Some("reasoning") => {
                    if has(part, "state")? || has(part, "text")? {
                        return Ok(true);
                    }
                    if has(part, "reasoning")? || has(part, "details")? {
                        return Ok(false);
                    }
                }
                Some("file") if has_key(part, "mediaType") => return Ok(true),
                _ => {}
            }
        }
        Ok(false)
    }

    pub fn has_aiv6_core_message_characteristics(msg: &Map<String, Value>) -> Detect<bool> {
        if msg.contains_key("parts") {
            return Ok(false);
        }
        let Some(Value::Array(content)) = msg.get("content") else {
            return Ok(false);
        };
        Ok(content.iter().any(|part| {
            matches!(
                part_type(part),
                Some("tool-approval-request" | "tool-approval-response")
            )
        }))
    }

    pub fn has_aiv5_core_message_characteristics(msg: &Map<String, Value>) -> Detect<bool> {
        if msg.contains_key("experimental_providerMetadata") {
            return Ok(false);
        }
        let Some(Value::Array(content)) = msg.get("content") else {
            return Ok(true);
        };
        for part in content {
            if !matches!(part, Value::Object(_) | Value::Array(_)) {
                continue;
            }
            let kind = part_type(part);
            if kind == Some("tool-result") && has_key(part, "output") {
                return Ok(true);
            }
            if kind == Some("tool-call") && has_key(part, "input") {
                return Ok(true);
            }
            if kind == Some("tool-result") && has_key(part, "result") {
                return Ok(false);
            }
            if kind == Some("tool-call") && has_key(part, "args") {
                return Ok(false);
            }
            if has_key(part, "mediaType") {
                return Ok(true);
            }
            if has_key(part, "mimeType") || has_key(part, "experimental_providerMetadata") {
                return Ok(false);
            }
            if kind == Some("reasoning") && has_key(part, "signature") {
                return Ok(false);
            }
            if kind == Some("redacted-reasoning") {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
