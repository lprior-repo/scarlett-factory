use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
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
        let date = match done.get("enteredAt") {
            None | Some(Value::Null | Value::Bool(_)) => continue,
            Some(Value::String(date)) => date.as_str(),
            Some(_) => return Ok(None),
        };
        let Some(entered) = js_date_parse(date) else {
            return Ok(None);
        };
        if entered >= since {
            done_at.push(date);
        }
    }
    Ok(Some(
        json!({"total": total, "createdAt": created_at, "doneAt": done_at}).to_string(),
    ))
}

fn js_date_parse(raw: &str) -> Option<i64> {
    if let Ok(at) = DateTime::parse_from_rfc3339(raw) {
        return Some(at.timestamp_millis());
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
    }
    if let Ok(at) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f") {
        return at
            .and_local_timezone(Local)
            .single()
            .map(|at| at.timestamp_millis());
    }
    DateTime::parse_from_rfc2822(raw)
        .ok()
        .map(|at| at.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAST: &str = "2026-12-10T12:00:00Z";
    const FIRST: &str = "2026-12-09T12:00:00Z";

    fn activity(history: Value) -> Option<String> {
        let card = json!({
            "board": "work",
            "createdAt": FIRST,
            "stages": ["done"],
            "stageHistory": history,
        });
        body([&card], 0, true).ok().flatten()
    }

    #[test]
    fn accepts_last_completion_and_does_not_read_earlier_entries() {
        let result = activity(json!([
            {"stage": "done", "enteredAt": FIRST},
            null,
            {"stage": "done", "enteredAt": LAST},
            {"stage": "intake"},
        ]));
        let expected = json!({"total": 1, "createdAt": [FIRST], "doneAt": [LAST]});
        assert_eq!(result, Some(expected.to_string()));
    }

    #[test]
    fn delegates_when_null_would_throw_before_last_completion() {
        let result = activity(json!([
            {"stage": "done", "enteredAt": FIRST},
            null,
            {"stage": "intake"},
        ]));
        assert_eq!(result, None);
    }
}
