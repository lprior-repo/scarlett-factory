use serde_json::{Value, json};

use crate::turn::FactoryError;

pub trait ThreadHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError>;
    fn prompt_messages(&self) -> Result<Vec<Value>, FactoryError> {
        chat_history(&self.stored_rows()?)
    }
    fn take_pending_user_messages(&self) -> Result<Vec<(String, Value)>, FactoryError> {
        Ok(Vec::new())
    }
    fn finish_with_pending_user_messages(
        &self,
    ) -> Result<Option<Vec<(String, Value)>>, FactoryError> {
        let messages = self.take_pending_user_messages()?;
        Ok((!messages.is_empty()).then_some(messages))
    }
}

const DEFAULT_DENIAL: &str = "Tool call was not approved by the user";

// Count serialized bytes without allocating a second request buffer.
pub(crate) fn serialized_size<T: serde::Serialize>(value: &T) -> Result<usize, FactoryError> {
    struct Bytes(usize);
    impl std::io::Write for Bytes {
        fn write(&mut self, part: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(part.len())
                .ok_or_else(|| std::io::Error::other("serialized size overflow"))?;
            Ok(part.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut bytes = Bytes(0);
    serde_json::to_writer(&mut bytes, value).map_err(|e| FactoryError::new(e.to_string()))?;
    Ok(bytes.0)
}

/// SQL rows already have a stable time/id order. Drop only whole older exchanges.
pub fn recent_chat(rows: &[Value], bytes: usize) -> Result<Vec<Value>, FactoryError> {
    let mut start = rows.len();
    let mut remaining = bytes;
    for (i, row) in rows.iter().enumerate().rev() {
        let size = serialized_size(row)?;
        let Some(left) = remaining.checked_sub(size) else {
            break;
        };
        remaining = left;
        if row["role"] == "user" || row["role"] == "signal" {
            start = i;
        }
    }
    let mut chat = Vec::new();
    for row in &rows[start..] {
        chat.extend(row_messages(row)?);
    }
    Ok(chat)
}

pub fn chat_history(rows: &[Value]) -> Result<Vec<Value>, FactoryError> {
    let mut keyed = rows
        .iter()
        .map(|row| Ok((created_at(row)?, row)))
        .collect::<Result<Vec<_>, FactoryError>>()?;
    keyed.sort_by(|a, b| a.0.cmp(b.0));
    let mut chat = Vec::new();
    for (_, row) in keyed {
        chat.extend(row_messages(row)?);
    }
    Ok(chat)
}

fn created_at(row: &Value) -> Result<&str, FactoryError> {
    row["createdAt"]
        .as_str()
        .ok_or_else(|| FactoryError::new("stored row has no createdAt"))
}

fn row_messages(row: &Value) -> Result<Vec<Value>, FactoryError> {
    let parts = &row["content"]["parts"];
    match (row["role"].as_str(), row["type"].as_str()) {
        (Some("signal"), Some("user")) | (Some("user"), Some("text")) => {
            Ok(vec![json!({"role": "user", "content": user_text(parts)?})])
        }
        (Some("assistant"), _) => assistant_messages(parts),
        (role, kind) => Err(FactoryError::new(format!(
            "unported stored row role and type: {role:?}, {kind:?}"
        ))),
    }
}

#[derive(Default)]
struct Step {
    text: String,
    calls: Vec<Value>,
    results: Vec<Value>,
}

impl Step {
    fn push_call(&mut self, invocation: &Value) -> Result<(), FactoryError> {
        let id = str_field(invocation, "toolCallId")?;
        let name = str_field(invocation, "toolName")?;
        let content = match invocation["state"].as_str() {
            Some("result") => invocation["result"].to_string(),
            Some("output-denied") => invocation["approval"]["reason"]
                .as_str()
                .unwrap_or(DEFAULT_DENIAL)
                .to_owned(),
            other => {
                return Err(FactoryError::new(format!("unported tool state: {other:?}")));
            }
        };
        self.calls.push(json!({
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": invocation["args"].to_string()},
        }));
        self.results.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": content,
        }));
        Ok(())
    }

    fn flush(&mut self, messages: &mut Vec<Value>) {
        if self.text.is_empty() && self.calls.is_empty() {
            return;
        }
        let content = if self.text.is_empty() && !self.calls.is_empty() {
            Value::Null
        } else {
            Value::String(std::mem::take(&mut self.text))
        };
        let mut message = json!({"role": "assistant", "content": content});
        if !self.calls.is_empty() {
            message["tool_calls"] = Value::Array(std::mem::take(&mut self.calls));
        }
        messages.push(message);
        messages.append(&mut self.results);
    }
}

fn assistant_messages(parts: &Value) -> Result<Vec<Value>, FactoryError> {
    let mut messages = Vec::new();
    let mut step = Step::default();
    for part in part_list(parts)? {
        match part["type"].as_str() {
            Some("text") => step.text.push_str(str_field(part, "text")?),
            Some("step-start") => step.flush(&mut messages),
            Some("tool-invocation") => step.push_call(&part["toolInvocation"])?,
            Some("error") => {}
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    step.flush(&mut messages);
    Ok(messages)
}

fn user_text(parts: &Value) -> Result<String, FactoryError> {
    let mut text = String::new();
    for part in part_list(parts)? {
        match part["type"].as_str() {
            Some("text") => text.push_str(str_field(part, "text")?),
            Some("step-start") => {}
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    Ok(text)
}

fn part_list(parts: &Value) -> Result<&[Value], FactoryError> {
    parts
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| FactoryError::new("stored row has no parts array"))
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, FactoryError> {
    value[key]
        .as_str()
        .ok_or_else(|| FactoryError::new(format!("stored part has no string {key}")))
}
