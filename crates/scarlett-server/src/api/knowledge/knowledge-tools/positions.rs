use sqlx::{Postgres, Row, Transaction};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use super::{DbResult, ToolError};

const POSITION_DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
const POSITION_INTEGER_DIGITS: &[u8] = b"123456789abcdefghijklmnopqrstuvwxyz";

pub(crate) fn digit_index(digits: &[u8], byte: u8) -> Option<usize> {
    digits.iter().position(|candidate| *candidate == byte)
}

pub(crate) fn position_midpoint(low: &str, high: Option<&str>) -> String {
    let mut low = low.as_bytes().to_vec();
    let mut high = high.map(|value| value.as_bytes().to_vec());
    let mut prefix = String::new();
    loop {
        if let Some(high_bytes) = high.as_mut() {
            let mut common = 0;
            while common < low.len()
                && common < high_bytes.len()
                && low[common] == high_bytes[common]
            {
                common += 1;
            }
            if common > 0 {
                prefix.push_str(std::str::from_utf8(&high_bytes[..common]).unwrap_or(""));
                low = low[common..].to_vec();
                *high_bytes = high_bytes[common..].to_vec();
            }
        }
        let low_digit = low
            .first()
            .and_then(|byte| digit_index(POSITION_DIGITS, *byte))
            .unwrap_or(0);
        let high_digit = high
            .as_ref()
            .and_then(|bytes| bytes.first())
            .and_then(|byte| digit_index(POSITION_DIGITS, *byte))
            .unwrap_or(POSITION_DIGITS.len());
        if high_digit > low_digit + 1 {
            prefix.push(POSITION_DIGITS[(low_digit + high_digit) / 2] as char);
            return prefix;
        }
        if let Some(high_bytes) = high.as_ref()
            && high_bytes.len() > 1
        {
            prefix.push(high_bytes[0] as char);
            return prefix;
        }
        prefix.push(POSITION_DIGITS[low_digit] as char);
        if !low.is_empty() {
            low = low[1..].to_vec();
        }
        high = None;
    }
}

pub(crate) fn position_integer(length: usize) -> String {
    let mut value = String::new();
    value.push(POSITION_DIGITS[length] as char);
    for _ in 0..length {
        value.push(POSITION_INTEGER_DIGITS[0] as char);
    }
    value
}

pub(crate) fn position_after(before: &str) -> String {
    if before.is_empty() {
        return position_integer(1);
    }
    let bytes = before.as_bytes();
    let length = digit_index(POSITION_DIGITS, bytes[0]).unwrap_or(0);
    let digits = &bytes[1..];
    let valid = length >= 1
        && digits.len() >= length
        && digits[..length]
            .iter()
            .all(|byte| digit_index(POSITION_INTEGER_DIGITS, *byte).is_some());
    if !valid {
        return if length + 1 < POSITION_DIGITS.len() {
            position_integer(length + 1)
        } else {
            position_midpoint(before, None)
        };
    }
    let digits = &digits[..length];
    let top = POSITION_INTEGER_DIGITS.len() - 1;
    let mut at = length as isize - 1;
    while at >= 0 && digits[at as usize] == POSITION_INTEGER_DIGITS[top] {
        at -= 1;
    }
    if at < 0 {
        return if length + 1 < POSITION_DIGITS.len() {
            position_integer(length + 1)
        } else {
            position_midpoint(before, None)
        };
    }
    let current = digit_index(POSITION_INTEGER_DIGITS, digits[at as usize]).unwrap_or(0);
    let next = POSITION_INTEGER_DIGITS[current + 1];
    let mut result = String::new();
    result.push(POSITION_DIGITS[length] as char);
    result.push_str(std::str::from_utf8(&digits[..at as usize]).unwrap_or(""));
    result.push(next as char);
    for _ in 0..(length - at as usize - 1) {
        result.push(POSITION_INTEGER_DIGITS[0] as char);
    }
    result
}

pub(crate) fn position_between(before: Option<&str>, after: Option<&str>) -> Result<String, ToolError> {
    if let (Some(before), Some(after)) = (before, after)
        && before >= after
    {
        return Err(ToolError::new(format!(
            "Invalid position range: {before} >= {after}"
        )));
    }
    Ok(match after {
        None => position_after(before.unwrap_or("")),
        Some(after) => position_midpoint(before.unwrap_or(""), Some(after)),
    })
}

pub(crate) async fn next_position(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    parent_id: &str,
    before: Option<&str>,
    after: Option<&str>,
) -> DbResult<String> {
    if let (Some(before), Some(after)) = (before, after) {
        return position_between(Some(before), Some(after));
    }
    if let Some(after) = after {
        let row = sqlx::query(
            "SELECT position FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND position<$5 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position DESC,id DESC LIMIT 1",
        )
        .bind(&context.org_id)
        .bind(context.project_id.to_string())
        .bind(&context.instance_key)
        .bind(parent_id)
        .bind(after)
        .fetch_optional(&mut **transaction)
        .await?;
        let previous = row
            .map(|row| row.try_get::<String, _>("position").map_err(ToolError::from))
            .transpose()?;
        return position_between(previous.as_deref(), Some(after));
    }
    let row = sqlx::query(
        "SELECT position FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY position DESC,id DESC LIMIT 1",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(parent_id)
    .fetch_optional(&mut **transaction)
    .await?;
    let last = row
        .map(|row| row.try_get::<String, _>("position").map_err(ToolError::from))
        .transpose()?;
    position_between(last.as_deref(), None)
}

