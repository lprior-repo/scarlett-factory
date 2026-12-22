use super::*;
pub(super) fn v1_task(
    task: &Value,
    include_artifacts: bool,
    history_length: Option<usize>,
) -> Value {
    let mut result = json!({
        "id":task["id"],
        "contextId":task["contextId"],
        "status":{"state":v1_state(task["status"]["state"].as_str().unwrap_or_default()),"timestamp":task["status"]["timestamp"]}
    });
    if let Some(message) = task
        .get("status")
        .and_then(|status| status.get("message"))
        .filter(|message| !message.is_null())
    {
        result["status"]["message"] = v1_message(message);
    }
    if history_length == Some(0) {
        result["history"] = json!([]);
    } else if let Some(history) = task.get("history").and_then(Value::as_array) {
        let start = history
            .len()
            .saturating_sub(history_length.unwrap_or(history.len()));
        result["history"] = Value::Array(history[start..].iter().map(v1_message).collect());
    }
    if include_artifacts {
        if let Some(artifacts) = task.get("artifacts").and_then(Value::as_array) {
            result["artifacts"] = Value::Array(artifacts.iter().map(v1_artifact).collect());
        }
    }
    if let Some(metadata) = task.get("metadata") {
        result["metadata"] = metadata.clone();
    }
    result
}
pub(super) fn v1_or_v03_task(
    task: &Value,
    version: Version,
    include_artifacts: bool,
    history_length: Option<usize>,
) -> Value {
    if version == Version::V10 {
        v1_task(task, include_artifacts, history_length)
    } else {
        let mut result = task.clone();
        if !include_artifacts {
            result
                .as_object_mut()
                .map(|object| object.remove("artifacts"));
        }
        if let (Some(length), Some(history)) = (
            history_length,
            result.get_mut("history").and_then(Value::as_array_mut),
        ) {
            if length < history.len() {
                let start = history.len() - length;
                history.drain(..start);
            }
        }
        result
    }
}

pub(super) fn generator_message(message: &Value) -> Option<Value> {
    let role = match message.get("role").and_then(Value::as_str)? {
        "user" => "user",
        "agent" => "assistant",
        _ => return None,
    };
    let parts = message
        .get("parts")?
        .as_array()?
        .iter()
        .map(|part| match part.get("kind").and_then(Value::as_str)? {
            "text" => Some(json!({"type":"text","text":part.get("text")?})),
            "file" => {
                let file = part.get("file")?;
                let mut normalized = json!({"type":"file"});
                if let Some(bytes) = file.get("bytes") {
                    normalized["data"] = bytes.clone();
                }
                if let Some(uri) = file.get("uri") {
                    normalized["url"] = uri.clone();
                }
                if let Some(mime) = file.get("mimeType") {
                    normalized["mediaType"] = mime.clone();
                }
                if let Some(name) = file.get("name") {
                    normalized["filename"] = name.clone();
                }
                Some(normalized)
            }
            "data" => return None,
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({"role":role,"content":parts}))
}

pub(super) fn message_parts(
    parts: &[Value],
    version: Version,
) -> Result<(Vec<Value>, Value), String> {
    let mut normalized = Vec::with_capacity(parts.len());
    let mut generate = Vec::with_capacity(parts.len());
    for part in parts {
        if !part.is_object() {
            return Err("Invalid message part".to_owned());
        }
        if version == Version::V10 {
            let members = ["text", "raw", "url", "data"]
                .iter()
                .filter(|key| part.get(**key).is_some())
                .count();
            if members != 1 {
                return Err(
                    "A v1 part must contain exactly one of text, raw, url, or data".to_owned(),
                );
            }
            if let Some(text) = part.get("text") {
                let Some(text) = text.as_str() else {
                    return Err("Invalid text part".to_owned());
                };
                let mut fields = json!({"kind":"text","text":text});
                copy_field(part, &mut fields, "metadata");
                generate.push(json!({"type":"text","text":text}));
                normalized.push(fields);
            } else if part.get("raw").is_some() || part.get("url").is_some() {
                let (key, field) = if part.get("raw").is_some() {
                    ("raw", "bytes")
                } else {
                    ("url", "uri")
                };
                let Some(value) = part.get(key).and_then(Value::as_str) else {
                    return Err("Invalid file part".to_owned());
                };
                if key == "raw"
                    && base64::Engine::decode(&base64::engine::general_purpose::STANDARD, value)
                        .is_err()
                {
                    return Err("Invalid raw file part: raw must be valid base64".to_owned());
                }
                let mut file = json!({(field):value});
                if let Some(media_type) = part.get("mediaType") {
                    file["mimeType"] = media_type.clone();
                }
                if let Some(filename) = part.get("filename") {
                    file["name"] = filename.clone();
                }
                let mut normalized_part = json!({"kind":"file","file":file});
                copy_field(part, &mut normalized_part, "metadata");
                let mut generate_part = json!({"type":"file"});
                if let Some(media_type) = part.get("mediaType") {
                    generate_part["mediaType"] = media_type.clone();
                }
                generate_part[if key == "raw" { "data" } else { "url" }] = json!(value);
                if let Some(filename) = part.get("filename") {
                    generate_part["filename"] = filename.clone();
                }
                generate.push(generate_part);
                normalized.push(normalized_part);
            } else if part.get("data").is_some() {
                return Err("Data parts are not supported in core messages".to_owned());
            } else {
                return Err("Invalid data part".to_owned());
            }
        } else {
            match part.get("kind").and_then(Value::as_str) {
                Some("text") => {
                    let Some(text) = part.get("text").and_then(Value::as_str) else {
                        return Err("Invalid text part".to_owned());
                    };
                    let mut normalized_part = json!({"kind":"text","text":text});
                    copy_field(part, &mut normalized_part, "metadata");
                    generate.push(json!({"type":"text","text":text}));
                    normalized.push(normalized_part);
                }
                Some("file") => {
                    let file = part
                        .get("file")
                        .ok_or_else(|| "Invalid file part".to_owned())?;
                    let (field, key) = if file["bytes"].is_string() {
                        ("bytes", "data")
                    } else if file["uri"].is_string() {
                        ("uri", "url")
                    } else {
                        return Err("Invalid file part".to_owned());
                    };
                    let Some(payload) = file.get(field).and_then(Value::as_str) else {
                        return Err("Invalid file part".to_owned());
                    };
                    if key == "data"
                        && base64::Engine::decode(
                            &base64::engine::general_purpose::STANDARD,
                            payload,
                        )
                        .is_err()
                    {
                        return Err("Invalid file part: bytes must be valid base64".to_owned());
                    }
                    let mut normalized_part = json!({"kind":"file","file":file});
                    copy_field(part, &mut normalized_part, "metadata");
                    let mut generate_part = json!({"type":"file"});
                    generate_part[key] = json!(payload);
                    if let Some(media_type) = file.get("mimeType") {
                        generate_part["mediaType"] = media_type.clone();
                    }
                    if let Some(filename) = file.get("name") {
                        generate_part["filename"] = filename.clone();
                    }
                    generate.push(generate_part);
                    normalized.push(normalized_part);
                }
                Some("data") => {
                    return Err("Data parts are not supported in core messages".to_owned());
                }
                _ => return Err("Invalid message part".to_owned()),
            }
        }
    }
    Ok((normalized, Value::Array(generate)))
}

fn copy_field(source: &Value, target: &mut Value, field: &str) {
    if let Some(value) = source.get(field) {
        target[field] = value.clone();
    }
}

pub(super) fn normalized_message(
    message: &Value,
    message_id: &str,
    role: &str,
    parts: Vec<Value>,
    context: &str,
    task: &str,
) -> Value {
    let mut result = json!({"kind":"message","messageId":message_id,"role":role,"parts":parts,"contextId":context,"taskId":task});
    for field in ["metadata", "extensions", "referenceTaskIds"] {
        copy_field(message, &mut result, field);
    }
    result
}

pub(super) fn v1_state(state: &str) -> &'static str {
    match state {
        "unknown" => "TASK_STATE_UNSPECIFIED",
        "submitted" => "TASK_STATE_SUBMITTED",
        "working" => "TASK_STATE_WORKING",
        "completed" => "TASK_STATE_COMPLETED",
        "failed" => "TASK_STATE_FAILED",
        "canceled" => "TASK_STATE_CANCELED",
        "input-required" => "TASK_STATE_INPUT_REQUIRED",
        "rejected" => "TASK_STATE_REJECTED",
        "auth-required" => "TASK_STATE_AUTH_REQUIRED",
        _ => "TASK_STATE_UNSPECIFIED",
    }
}

pub(super) fn v1_message(message: &Value) -> Value {
    let mut result = json!({"messageId":message["messageId"],"role":if message["role"] == "agent" {"ROLE_AGENT"} else {"ROLE_USER"}});
    if let Some(parts) = message.get("parts").and_then(Value::as_array) {
        result["parts"] = Value::Array(parts.iter().map(v1_part).collect());
    }
    for field in [
        "contextId",
        "taskId",
        "metadata",
        "extensions",
        "referenceTaskIds",
    ] {
        copy_field(message, &mut result, field);
    }
    result
}

fn v1_part(part: &Value) -> Value {
    let mut result = match part["kind"].as_str() {
        Some("text") => {
            let mut output = json!({"text":part["text"]});
            if let Some(metadata) = part.get("metadata") {
                output["metadata"] = metadata.clone();
            }
            output
        }
        Some("file") => {
            let file = &part["file"];
            if let Some(uri) = file.get("uri") {
                let mut output = json!({"url":uri});
                if let Some(mime) = file.get("mimeType") {
                    output["mediaType"] = mime.clone();
                }
                if let Some(name) = file.get("name") {
                    output["filename"] = name.clone();
                }
                output
            } else {
                let mut output = json!({"raw":file["bytes"]});
                if let Some(mime) = file.get("mimeType") {
                    output["mediaType"] = mime.clone();
                }
                if let Some(name) = file.get("name") {
                    output["filename"] = name.clone();
                }
                output
            }
        }
        _ => json!({"data":part["data"]}),
    };
    copy_field(part, &mut result, "metadata");
    result
}

pub(super) fn v1_artifact(artifact: &Value) -> Value {
    let mut result = json!({"artifactId":artifact["artifactId"]});
    for field in ["name", "description", "metadata", "extensions"] {
        copy_field(artifact, &mut result, field);
    }
    if let Some(parts) = artifact.get("parts").and_then(Value::as_array) {
        result["parts"] = Value::Array(parts.iter().map(v1_part).collect());
    }
    result
}
