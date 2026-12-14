use chrono::DateTime;
use serde_json::{Map, Value, json};

use mastra_pg::controller_turn_messages::TurnScope;
use mastra_pg::js_value::{JsValue, js_text};
use mastra_pg::memory_message_save::NewMessage;
use mastra_pg::memory_messages::MemoryMessage;
use thiserror::Error;

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TurnRowError {
    #[error("stored row {index} has no string id")]
    MissingId { index: usize },

    #[error("stored row {index} ({id}) has no string role")]
    MissingRole { index: usize, id: String },

    #[error(
        "stored row {index} ({id}) has role {role:?}, outside the stored signal and assistant roles"
    )]
    UnknownRole {
        index: usize,
        id: String,
        role: String,
    },

    #[error("stored row {index} ({id}) has no string type")]
    MissingType { index: usize, id: String },

    #[error("stored row {index} ({id}) has no createdAt")]
    MissingCreatedAt { index: usize, id: String },

    #[error("stored row {index} ({id}) has a non-RFC3339 createdAt {value:?}")]
    Timestamp {
        index: usize,
        id: String,
        value: String,
    },

    #[error(
        "stored row {index} ({id}) is scoped to thread {thread_id:?} resource {resource_id:?}, outside the turn scope"
    )]
    ForeignBounds {
        index: usize,
        id: String,
        thread_id: Option<String>,
        resource_id: Option<String>,
    },

    #[error("stored row {index} ({id}) has no object content")]
    MissingContent { index: usize, id: String },
}

pub fn parse_turn_rows<'a>(
    scope: TurnScope<'_>,
    rows: &'a [Value],
) -> Result<Vec<NewMessage<'a>>, TurnRowError> {
    let mut messages = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        messages.push(parse_row(scope, index, row)?);
    }
    Ok(messages)
}

fn parse_row<'a>(
    scope: TurnScope<'_>,
    index: usize,
    row: &'a Value,
) -> Result<NewMessage<'a>, TurnRowError> {
    let id = match str_field(row, "id") {
        Some(id) if !id.is_empty() => id,
        _ => return Err(TurnRowError::MissingId { index }),
    };
    let role = match str_field(row, "role") {
        Some(role) => role,
        None => {
            return Err(TurnRowError::MissingRole {
                index,
                id: id.to_owned(),
            });
        }
    };
    if role != "signal" && role != "assistant" {
        return Err(TurnRowError::UnknownRole {
            index,
            id: id.to_owned(),
            role: role.to_owned(),
        });
    }
    let msg_type = match str_field(row, "type") {
        Some(msg_type) => msg_type,
        None => {
            return Err(TurnRowError::MissingType {
                index,
                id: id.to_owned(),
            });
        }
    };
    let created_at = match str_field(row, "createdAt") {
        Some(created_at) => created_at,
        None => {
            return Err(TurnRowError::MissingCreatedAt {
                index,
                id: id.to_owned(),
            });
        }
    };
    if DateTime::parse_from_rfc3339(created_at).is_err() {
        return Err(TurnRowError::Timestamp {
            index,
            id: id.to_owned(),
            value: created_at.to_owned(),
        });
    }
    let thread_id = str_field(row, "threadId");
    let resource_id = str_field(row, "resourceId");
    if thread_id != Some(scope.thread_id) || resource_id != Some(scope.resource_id) {
        return Err(TurnRowError::ForeignBounds {
            index,
            id: id.to_owned(),
            thread_id: thread_id.map(str::to_owned),
            resource_id: resource_id.map(str::to_owned),
        });
    }
    let content = match row.get("content") {
        Some(content) if content.is_object() => content,
        _ => {
            return Err(TurnRowError::MissingContent {
                index,
                id: id.to_owned(),
            });
        }
    };
    let msg_type =
        if role == "assistant" && content.get("format").and_then(Value::as_u64) == Some(2) {
            "v2"
        } else {
            msg_type
        };
    Ok(NewMessage {
        id,
        thread_id,
        resource_id,
        role,
        content,
        created_at,
        msg_type: Some(msg_type),
    })
}

#[must_use]
pub fn stored_row(message: &MemoryMessage) -> Value {
    json!({
        "id": message.id,
        "role": message.role,
        "createdAt": message.created_at,
        "threadId": message.thread_id,
        "resourceId": message.resource_id,
        "type": message.msg_type,
        "content": js_to_json(&message.content),
    })
}

#[must_use]
pub fn js_to_json(value: &JsValue) -> Value {
    match value {
        JsValue::Null => Value::Null,
        JsValue::Bool(flag) => Value::Bool(*flag),
        JsValue::Number(number) => Value::Number(number.clone()),
        JsValue::Str(units) => Value::String(js_text(units)),
        JsValue::Array(items) => Value::Array(items.iter().map(js_to_json).collect()),
        JsValue::Object(entries) => {
            let mut object = Map::with_capacity(entries.len());
            for (key, value) in entries {
                object.insert(js_text(key), js_to_json(value));
            }
            Value::Object(object)
        }
    }
}

fn str_field<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key)?.as_str()
}

#[cfg(test)]
mod tests {
    use super::parse_turn_rows;
    use mastra_pg::controller_turn_messages::TurnScope;
    use serde_json::json;

    #[test]
    fn postgres_turn_rows_store_assistant_messages_as_v2() -> Result<(), super::TurnRowError> {
        let rows = [
            json!({
                "id":"assistant-id",
                "role":"assistant",
                "type":"text",
                "createdAt":"2026-12-14T00:00:00.000Z",
                "threadId":"thread-id",
                "resourceId":"resource-id",
                "content":{"format":2,"parts":[]}
            }),
            json!({
                "id":"legacy-assistant-id",
                "role":"assistant",
                "type":"text-legacy",
                "createdAt":"2026-12-14T00:00:00.000Z",
                "threadId":"thread-id",
                "resourceId":"resource-id",
                "content":{"format":1,"parts":[]}
            }),
        ];
        let scope = TurnScope {
            thread_id: "thread-id",
            resource_id: "resource-id",
        };
        let parsed = parse_turn_rows(scope, &rows)?;
        assert_eq!(parsed[0].msg_type, Some("v2"));
        assert_eq!(parsed[1].msg_type, Some("text-legacy"));
        Ok(())
    }
}
