use jiff::{Timestamp, civil, tz::TimeZone};

use super::*;

pub(super) fn normalize(body: &mut Value) -> Vec<Value> {
    if !body.is_object() {
        return vec![mismatch("root", "object", Some(body))];
    }
    let mut issues = Vec::new();
    issues.extend(validation_issue(body, "itemId", "string"));
    if let Some(attempt) = body.get("attempt") {
        let message = match attempt.as_i64() {
            Some(value) if value < 0 => Some("Too small: expected number to be >=0".to_owned()),
            Some(value) if i32::try_from(value).is_err() => {
                Some("Too big: expected a 32-bit integer".to_owned())
            }
            Some(_) => None,
            None if attempt.is_number() => {
                Some("Invalid input: expected int, received number".to_owned())
            }
            None => Some(format!(
                "Invalid input: expected number, received {}",
                json_type_name(Some(attempt))
            )),
        };
        issues.extend(message.map(|message| json!({"field":"attempt","message":message})));
    }
    if body.get("traceId").is_some() {
        issues.extend(validation_issue(body, "traceId", "string"));
    }
    if let Some(error) = body.get("error").filter(|error| !error.is_null()) {
        if !error.is_object() {
            issues.push(mismatch("error", "object", Some(error)));
        } else if !error.get("message").is_some_and(Value::is_string) {
            issues.push(mismatch("error.message", "string", error.get("message")));
        }
    }
    if let Some(scores) = body.get("scores") {
        match scores.as_array() {
            Some(scores) => scores
                .iter()
                .enumerate()
                .for_each(|(index, score)| score_issues(index, score, &mut issues)),
            None => issues.push(mismatch("scores", "array", Some(scores))),
        }
    }
    for field in ["startedAt", "completedAt"] {
        let Some(value) = body.get(field) else {
            continue;
        };
        match coerce_date(value) {
            Some(timestamp) => body[field] = Value::String(timestamp.to_string()),
            None => issues.push(json!({
                "field":field,
                "message":"Invalid input: expected date, received Date"
            })),
        }
    }
    issues
}

fn mismatch(field: &str, expected: &str, value: Option<&Value>) -> Value {
    json!({
        "field":field,
        "message":format!("Invalid input: expected {expected}, received {}", json_type_name(value))
    })
}

fn score_issues(index: usize, score: &Value, issues: &mut Vec<Value>) {
    if !score.is_object() {
        issues.push(mismatch(&format!("scores.{index}"), "object", Some(score)));
        return;
    }
    for (field, expected, required) in [
        ("scorerId", "string", true),
        ("scorerName", "string", false),
        ("score", "number", true),
        ("reason", "string", false),
        ("metadata", "record", false),
    ] {
        let value = score.get(field);
        let valid = match (value, expected) {
            (None, _) => !required,
            (Some(value), "string") => value.is_string(),
            (Some(value), "number") => value.is_number(),
            (Some(value), _) => value.is_object(),
        };
        if !valid {
            issues.push(mismatch(
                &format!("scores.{index}.{field}"),
                expected,
                value,
            ));
        }
    }
}

fn coerce_date(value: &Value) -> Option<Timestamp> {
    match value {
        Value::Null => Some(Timestamp::UNIX_EPOCH),
        Value::Number(number) => Timestamp::from_millisecond(number.as_i64()?).ok(),
        Value::String(text) => text
            .parse::<Timestamp>()
            .ok()
            .or_else(|| utc(text.parse::<civil::DateTime>().ok()?))
            .or_else(|| utc(text.parse::<civil::Date>().ok()?.at(0, 0, 0, 0))),
        _ => None,
    }
}

fn utc(datetime: civil::DateTime) -> Option<Timestamp> {
    datetime
        .to_zoned_datetime(TimeZone::UTC)
        .ok()
        .map(|zoned| zoned.timestamp())
}
