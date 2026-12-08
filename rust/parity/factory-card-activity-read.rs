//! Read-only Factory card activity over a shared board snapshot.

use chrono::DateTime;
use serde_json::{Value, json};

use super::factory_js_fault::{JsFault, field, includes_done};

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

/// The `findLast` of `card.stageHistory` for an entry whose `stage` is `done`, from the end, as
/// `doneAt` reads it (routes/work-item-activity.js:5-8). A null entry throws on its `stage` read.
fn done_entry(history: Option<&Value>) -> Result<Option<&Value>, JsFault> {
    let entries = match history {
        None => return Err(JsFault::UndefinedProperty("findLast")),
        Some(Value::Null) => return Err(JsFault::NullProperty("findLast")),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err(JsFault::NotAFunction("card.stageHistory.findLast")),
    };
    for entry in entries.iter().rev() {
        if field(Some(entry), "stage")?.and_then(Value::as_str) == Some("done") {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

/// Use only after the storage guard proves the built-in Work definition, whose completed stage
/// is `done`. A card on a missing board has no completed phase. Sessions are irrelevant.
/// `Ok(None)` is a shape the native body does not model, so the Node route answers it. `work_done`
/// is whether the stored Work board has its completed phase; an absent Work board (a failed seed)
/// gives its cards no completed phase (`boardFlow(undefined)`, semantics.js:37-38).
pub(super) fn body<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    since: i64,
    work_done: bool,
) -> Result<Option<String>, JsFault> {
    let mut total = 0;
    let mut created_at = Vec::new();
    let mut done_at = Vec::new();
    for card in cards {
        total += 1;
        let Some(date) = card["createdAt"].as_str() else {
            return Ok(None);
        };
        let Ok(created) = DateTime::parse_from_rfc3339(date) else {
            return Ok(None);
        };
        if created.timestamp_millis() >= since {
            created_at.push(date);
        }
        if !card["board"].is_null() {
            let Some(board) = card["board"].as_str() else {
                return Ok(None);
            };
            if board != "work" {
                continue;
            }
        }
        if !work_done {
            continue;
        }
        if !includes_done(card.get("stages"))? {
            continue;
        }
        let Some(done) = done_entry(card.get("stageHistory"))? else {
            continue;
        };
        // `enteredAt` undefined or null is skipped: `Date.parse` of either is NaN
        // (routes/work-item-activity.js:19). Other non-string values are not modelled here.
        let date = match done.get("enteredAt") {
            None | Some(Value::Null) => continue,
            Some(Value::String(date)) => date.as_str(),
            Some(_) => return Ok(None),
        };
        let Ok(entered) = DateTime::parse_from_rfc3339(date) else {
            return Ok(None);
        };
        if entered.timestamp_millis() >= since {
            done_at.push(date);
        }
    }
    Ok(Some(
        json!({"total": total, "createdAt": created_at, "doneAt": done_at}).to_string(),
    ))
}
