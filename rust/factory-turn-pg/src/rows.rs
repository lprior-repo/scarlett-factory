//! The storage form a turn writes and reads: parsing and validating the rows
//! a turn hands to `RowSink`, and projecting loaded messages back into the
//! stored row shape `ThreadHistory` consumes.

use serde_json::{Map, Value, json};

use mastra_pg::controller_turn_messages::TurnScope;
use mastra_pg::js_value::{JsValue, js_text};
use mastra_pg::memory_message_save::NewMessage;
use mastra_pg::memory_messages::MemoryMessage;
use thiserror::Error;

/// A stored row the turn sink refuses: malformed, or outside the authorized
/// thread and resource. The first refusal names the offending row.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum TurnRowError {
    /// The row carries no non-empty string `id`.
    #[error("stored row {index} has no string id")]
    MissingId { index: usize },

    /// The row carries no string `role`.
    #[error("stored row {index} ({id}) has no string role")]
    MissingRole { index: usize, id: String },

    /// The role is neither `signal` nor `assistant`.
    #[error("stored row {index} ({id}) has role {role:?}, outside the stored signal and assistant roles")]
    UnknownRole { index: usize, id: String, role: String },

    /// The row carries no string `type`.
    #[error("stored row {index} ({id}) has no string type")]
    MissingType { index: usize, id: String },

    /// The row carries no `createdAt`.
    #[error("stored row {index} ({id}) has no createdAt")]
    MissingCreatedAt { index: usize, id: String },

    /// `createdAt` is not RFC 3339.
    #[error("stored row {index} ({id}) has a non-RFC3339 createdAt {value:?}")]
    Timestamp { index: usize, id: String, value: String },

    /// The row's bounds sit outside the authorized thread or resource.
    #[error("stored row {index} ({id}) is scoped to thread {thread_id:?} resource {resource_id:?}, outside the turn scope")]
    ForeignBounds {
        index: usize,
        id: String,
        thread_id: Option<String>,
        resource_id: Option<String>,
    },

    /// The row carries no object `content`.
    #[error("stored row {index} ({id}) has no object content")]
    MissingContent { index: usize, id: String },
}

/// Parses every row against the scope before any write: signal and assistant
/// roles only, an explicit `type`, an RFC3339 `createdAt`, and bounds inside
/// the authorized thread and resource. The first refusal names the offending
/// row; on success every row becomes a [`NewMessage`] carrying the exact
/// received form.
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
            })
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
            })
        }
    };
    let created_at = match str_field(row, "createdAt") {
        Some(created_at) => created_at,
        None => {
            return Err(TurnRowError::MissingCreatedAt {
                index,
                id: id.to_owned(),
            })
        }
    };
    if !is_rfc3339(created_at) {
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
            })
        }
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

/// The stored row a loaded message projects into: the shape `chat_history`
/// reads, with the immutable id, role, explicit type, bounds and timestamp
/// exactly as stored.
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

/// A loaded JS value as its JSON document: lone-surrogate strings decode as
/// Node's UTF-8 encoder writes them.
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

const MONTH_DAYS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// RFC 3339 `full-date` `T` `full-time` `[time-secfrac]` `time-offset`, the
/// form the controller clock and the thread timestamps use.
fn is_rfc3339(text: &str) -> bool {
    rfc3339_shape(text).is_some()
}

fn rfc3339_shape(text: &str) -> Option<()> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year = year_at(bytes, 0)?;
    if !fixed_at(bytes, 4, b'-') || !fixed_at(bytes, 7, b'-') {
        return None;
    }
    let month = pair_at(bytes, 5)?;
    let day = pair_at(bytes, 8)?;
    if !valid_calendar_date(year, month, day) {
        return None;
    }
    if !fixed_at(bytes, 10, b'T') && !fixed_at(bytes, 10, b't') {
        return None;
    }
    let hour = pair_at(bytes, 11)?;
    let minute = pair_at(bytes, 14)?;
    let second = pair_at(bytes, 17)?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    if !fixed_at(bytes, 13, b':') || !fixed_at(bytes, 16, b':') {
        return None;
    }
    let mut cursor = 19;
    if fixed_at(bytes, cursor, b'.') {
        let mut fraction = cursor.checked_add(1)?;
        while matches!(bytes.get(fraction), Some(b'0'..=b'9')) {
            fraction = fraction.checked_add(1)?;
        }
        cursor = fraction;
    }
    match bytes.get(cursor) {
        Some(b'Z') | Some(b'z') => (cursor.checked_add(1) == Some(bytes.len())).then_some(()),
        Some(b'+') | Some(b'-') => {
            if cursor.checked_add(6) != Some(bytes.len()) {
                return None;
            }
            let offset_hour = pair_at(bytes, cursor.checked_add(1)?)?;
            let offset_minute = pair_at(bytes, cursor.checked_add(4)?)?;
            (fixed_at(bytes, cursor.checked_add(3)?, b':')
                && offset_hour <= 23
                && offset_minute <= 59)
                .then_some(())
        }
        _ => None,
    }
}

fn year_at(bytes: &[u8], index: usize) -> Option<u32> {
    let thousands = digit_at(bytes, index)?;
    let hundreds = digit_at(bytes, index.checked_add(1)?)?;
    let tens = digit_at(bytes, index.checked_add(2)?)?;
    let ones = digit_at(bytes, index.checked_add(3)?)?;
    let high = thousands.checked_mul(10)?.checked_add(hundreds)?;
    let mid = high.checked_mul(10)?.checked_add(tens)?;
    mid.checked_mul(10)?.checked_add(ones)
}

fn pair_at(bytes: &[u8], index: usize) -> Option<u32> {
    let high = digit_at(bytes, index)?;
    let low = digit_at(bytes, index.checked_add(1)?)?;
    high.checked_mul(10)?.checked_add(low)
}

fn digit_at(bytes: &[u8], index: usize) -> Option<u32> {
    let byte = *bytes.get(index)?;
    let digit = byte.checked_sub(b'0')?;
    (digit <= 9).then_some(u32::from(digit))
}

fn fixed_at(bytes: &[u8], index: usize, byte: u8) -> bool {
    bytes.get(index) == Some(&byte)
}

fn valid_calendar_date(year: u32, month: u32, day: u32) -> bool {
    if !(1..=12).contains(&month) {
        return false;
    }
    let Some(last) = month
        .checked_sub(1)
        .and_then(|index| MONTH_DAYS.get(usize::try_from(index).ok()?))
    else {
        return false;
    };
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let max_day = if month == 2 && leap { 29 } else { *last };
    day >= 1 && day <= max_day
}