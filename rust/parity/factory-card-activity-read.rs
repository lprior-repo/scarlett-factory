//! Read-only Factory card activity over a shared board snapshot.

use chrono::DateTime;
use serde_json::{Value, json};

pub(super) fn since(input: Option<&str>) -> Option<i64> {
    let input = input?;
    let bytes = input.as_bytes();
    if bytes.get(10) != Some(&b'T')
        || !bytes.get(..4)?.iter().all(u8::is_ascii_digit)
        || !(bytes.ends_with(b"Z")
            || matches!(bytes.get(bytes.len().checked_sub(6)?)?, b'+' | b'-')
                && bytes.get(bytes.len() - 3) == Some(&b':'))
    {
        return None;
    }
    DateTime::parse_from_rfc3339(input)
        .ok()
        .filter(|time| time.timestamp_subsec_millis() < 1000)
        .map(|time| time.timestamp_millis())
}

/// Use only after the storage guard proves the built-in Work definition, whose completed stage
/// is `done`. A card on a missing board has no completed phase. Sessions are irrelevant.
pub(super) fn body<'a>(cards: impl IntoIterator<Item = &'a Value>, since: i64) -> Option<String> {
    let mut total = 0;
    let mut created_at = Vec::new();
    let mut done_at = Vec::new();
    for card in cards {
        total += 1;
        let date = card["createdAt"].as_str()?;
        if DateTime::parse_from_rfc3339(date).ok()?.timestamp_millis() >= since {
            created_at.push(date);
        }
        if !card["board"].is_null() && card["board"].as_str()? != "work" {
            continue;
        }
        if !card["stages"]
            .as_array()?
            .iter()
            .any(|stage| stage == "done")
        {
            continue;
        }
        let mut done = None;
        for entry in card["stageHistory"].as_array()?.iter().rev() {
            // The original's findLast reads `entry.stage` on each entry from the end; a null
            // entry throws there, so it has no native result and must delegate.
            if entry.is_null() {
                return None;
            }
            if entry["stage"] == "done" {
                done = Some(entry);
                break;
            }
        }
        let Some(done) = done else {
            continue;
        };
        let date = done["enteredAt"].as_str()?;
        if DateTime::parse_from_rfc3339(date).ok()?.timestamp_millis() >= since {
            done_at.push(date);
        }
    }
    Some(json!({"total": total, "createdAt": created_at, "doneAt": done_at}).to_string())
}
