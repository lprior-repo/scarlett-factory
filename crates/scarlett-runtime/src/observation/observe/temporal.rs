use super::js_text::js_number_text;
use serde_json::{Value, json};

const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const DAY_MS: f64 = 24.0 * HOUR_MS;
const WEEK_MS: f64 = 7.0 * DAY_MS;
const MONTH_MS: f64 = 30.0 * DAY_MS;
const YEAR_MS: f64 = 365.0 * DAY_MS;
const MIN_GAP_MS: f64 = 600_000.0;
const MAX_TIME_MS: f64 = 8.64e15;
const REMINDER_TYPE: &str = "temporal-gap";
const MARKER_PREFIX: &str = "__temporal_";
const GAP_ID_PREFIX: &str = "__temporal_gap_";

#[derive(Clone, Debug, PartialEq)]
pub struct TemporalMessage {
    pub id: String,
    pub created_at_ms: f64,
    pub part_created_at_ms: Vec<f64>,
    pub metadata: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TemporalGapSignal {
    pub id_prefix: &'static str,
    pub signal_type: &'static str,
    pub tag_name: &'static str,
    pub contents: String,
    pub created_at_ms: f64,
    pub accepted_at_ms: f64,
    pub attributes: Value,
    pub metadata: Value,
}

pub fn is_temporal_marker(message: &TemporalMessage) -> bool {
    message.id.starts_with(MARKER_PREFIX)
}

fn is_marker_for(message: &TemporalMessage, target_id: &str) -> bool {
    if !is_temporal_marker(message) {
        return false;
    }
    let precedes =
        |value: &Value| value.get("precedesMessageId").and_then(Value::as_str) == Some(target_id);
    precedes(&message.metadata)
        || message
            .metadata
            .get("systemReminder")
            .is_some_and(|reminder| {
                reminder.get("type").and_then(Value::as_str) == Some(REMINDER_TYPE)
                    && precedes(reminder)
            })
}

pub fn time_clip(ms: f64) -> f64 {
    if !ms.is_finite() || ms.abs() > MAX_TIME_MS {
        return f64::NAN;
    }
    ms.trunc() + 0.0
}

fn checked_i64(value: f64) -> Option<i64> {
    match value.trunc().to_string().parse::<i64>() {
        Ok(value) => Some(value),
        Err(_) => None,
    }
}

pub fn format_timestamp_text(ms: f64, render: &dyn Fn(i64) -> String) -> String {
    let clipped = time_clip(ms);
    if clipped.is_nan() {
        return "Invalid Date".to_owned();
    }
    match checked_i64(clipped) {
        Some(value) => render(value),
        None => "Invalid Date".to_owned(),
    }
}

fn js_number(value: f64) -> Value {
    const MAX_SAFE: f64 = 9_007_199_254_740_992.0;
    if value.fract() == 0.0 && value.abs() <= MAX_SAFE {
        return match checked_i64(value) {
            Some(value) => Value::from(value),
            None => Value::from(value),
        };
    }
    Value::from(value)
}

fn unit(value: f64, name: &str) -> String {
    let plural = if value == 1.0 { "" } else { "s" };
    format!("{} {name}{plural}", js_number_text(value))
}

pub fn format_temporal_gap(diff_ms: f64) -> Option<String> {
    if diff_ms < MIN_GAP_MS {
        return None;
    }
    if diff_ms < HOUR_MS {
        let minutes = (diff_ms / MINUTE_MS + 0.5).floor().max(1.0);
        return Some(format!("{} later", unit(minutes, "minute")));
    }
    let (primary_ms, primary, secondary_ms, secondary) = if diff_ms < DAY_MS {
        (HOUR_MS, "hour", MINUTE_MS, "minute")
    } else if diff_ms < WEEK_MS {
        (DAY_MS, "day", HOUR_MS, "hour")
    } else if diff_ms < MONTH_MS {
        (WEEK_MS, "week", DAY_MS, "day")
    } else if diff_ms < YEAR_MS {
        (MONTH_MS, "month", WEEK_MS, "week")
    } else {
        (YEAR_MS, "year", MONTH_MS, "month")
    };
    let primary_value = (diff_ms / primary_ms).floor();
    let remainder = diff_ms - primary_value * primary_ms;
    let secondary_value = (remainder / secondary_ms).floor();
    let mut parts = vec![unit(primary_value, primary)];
    if secondary_value > 0.0 {
        parts.push(unit(secondary_value, secondary));
    }
    Some(format!("{} later", parts.join(" ")))
}

fn part_timestamp_ms(message: &TemporalMessage, first: bool) -> f64 {
    let picked = if first {
        message.part_created_at_ms.first()
    } else {
        message.part_created_at_ms.last()
    };
    match picked {
        Some(timestamp) => *timestamp,
        None => message.created_at_ms,
    }
}

pub fn plan_temporal_gap(
    all: &[TemporalMessage],
    latest_input: &TemporalMessage,
    format_timestamp: &dyn Fn(f64) -> String,
) -> Option<TemporalGapSignal> {
    if is_temporal_marker(latest_input) {
        return None;
    }
    let latest_index = all
        .iter()
        .position(|message| message.id == latest_input.id)?;
    if latest_index == 0
        || all
            .iter()
            .any(|message| is_marker_for(message, &latest_input.id))
    {
        return None;
    }
    let previous = all
        .get(..latest_index)?
        .iter()
        .rev()
        .find(|message| !is_temporal_marker(message))?;
    let timestamp = part_timestamp_ms(latest_input, true);
    let gap_ms = timestamp - part_timestamp_ms(previous, false);
    let gap_text = format_temporal_gap(gap_ms)?;
    let formatted = format_timestamp(timestamp);
    let contents = format!("{gap_text} \u{2014} {formatted}");
    let attributes = json!({
        "type": REMINDER_TYPE,
        "gapText": gap_text,
        "gapMs": js_number(gap_ms),
        "timestamp": formatted,
        "timestampMs": js_number(timestamp),
        "precedesMessageId": latest_input.id,
    });
    let metadata = json!({
        "reminderType": REMINDER_TYPE,
        "gapText": gap_text,
        "gapMs": js_number(gap_ms),
        "timestamp": formatted,
        "timestampMs": js_number(timestamp),
        "precedesMessageId": latest_input.id,
        "systemReminder": {
            "type": REMINDER_TYPE,
            "message": contents,
            "gapText": gap_text,
            "gapMs": js_number(gap_ms),
            "timestamp": formatted,
            "timestampMs": js_number(timestamp),
            "precedesMessageId": latest_input.id,
        },
    });
    Some(TemporalGapSignal {
        id_prefix: GAP_ID_PREFIX,
        signal_type: "reactive",
        tag_name: "system-reminder",
        contents,
        created_at_ms: timestamp - 1.0,
        accepted_at_ms: timestamp,
        attributes,
        metadata,
    })
}
