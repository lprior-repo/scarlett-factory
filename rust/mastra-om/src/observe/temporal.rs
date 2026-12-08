//! Temporal-gap reminders. Port of `insertTemporalGapMarkers` and helpers in `@mastra/memory`
//! (`dist/src-CHDmfrJu.js`): `formatTemporalGap` at `:25816`, message timestamp helpers at
//! `:25852-25861`, marker planner at `:40751-40830`.
//!
//! The timestamp text (an `Intl.DateTimeFormat` call in the original) is injected by the caller, so
//! the planner stays pure. The caller emits the signal with id `__temporal_gap_<uuid>`, type
//! `reactive` and tag `system-reminder`.

use serde_json::{Value, json};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;
const WEEK_MS: i64 = 7 * DAY_MS;
const MONTH_MS: i64 = 30 * DAY_MS;
const YEAR_MS: i64 = 365 * DAY_MS;
/// Gaps below this produce no reminder.
const MIN_GAP_MS: i64 = 600_000;
const REMINDER_TYPE: &str = "temporal-gap";
const MARKER_PREFIX: &str = "__temporal_";

/// A message as the planner reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct TemporalMessage {
    pub id: String,
    pub created_at_ms: i64,
    /// `createdAt` of each part that carries a numeric one, in part order.
    pub part_created_at_ms: Vec<i64>,
    /// `content.metadata`.
    pub metadata: Value,
}

/// A reminder to emit.
#[derive(Clone, Debug, PartialEq)]
pub struct TemporalGapSignal {
    pub contents: String,
    pub created_at_ms: i64,
    pub accepted_at_ms: i64,
    pub attributes: Value,
    pub metadata: Value,
}

/// `isTemporalGapMarker`: a message whose id carries the temporal prefix.
pub fn is_temporal_marker(message: &TemporalMessage) -> bool {
    message.id.starts_with(MARKER_PREFIX)
}

/// `isTemporalGapMarkerForMessage`: a marker that precedes `target_id`, directly or through its
/// `systemReminder` block.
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

fn unit(value: i64, name: &str) -> String {
    let plural = if value == 1 { "" } else { "s" };
    format!("{value} {name}{plural}")
}

/// `formatTemporalGap`: relative gap text, or `None` under ten minutes.
pub fn format_temporal_gap(diff_ms: i64) -> Option<String> {
    if diff_ms < MIN_GAP_MS {
        return None;
    }
    if diff_ms < HOUR_MS {
        let minutes = (diff_ms + MINUTE_MS / 2) / MINUTE_MS;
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
    let primary_value = diff_ms / primary_ms;
    let remainder = diff_ms - primary_value * primary_ms;
    let secondary_value = remainder / secondary_ms;
    let mut parts = vec![unit(primary_value, primary)];
    if secondary_value > 0 {
        parts.push(unit(secondary_value, secondary));
    }
    Some(format!("{} later", parts.join(" ")))
}

/// `getMessagePartTimestamp`: first or last numeric part timestamp, else the message's `createdAt`.
fn part_timestamp_ms(message: &TemporalMessage, first: bool) -> i64 {
    let picked = if first {
        message.part_created_at_ms.first()
    } else {
        message.part_created_at_ms.last()
    };
    picked.copied().unwrap_or(message.created_at_ms)
}

/// `insertTemporalGapMarkers`: the reminder for the latest input message, or `None` when none
/// applies. None applies when the latest is a marker, is the first message, is already preceded by
/// a reminder, has no non-marker predecessor, or its gap is under ten minutes.
///
/// `all` is the observable message list in order and must contain `latest_input`.
pub fn plan_temporal_gap(
    all: &[TemporalMessage],
    latest_input: &TemporalMessage,
    format_timestamp: &dyn Fn(i64) -> String,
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
    let previous = all[..latest_index]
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
        "gapMs": gap_ms,
        "timestamp": formatted,
        "timestampMs": timestamp,
        "precedesMessageId": latest_input.id,
    });
    let metadata = json!({
        "reminderType": REMINDER_TYPE,
        "gapText": gap_text,
        "gapMs": gap_ms,
        "timestamp": formatted,
        "timestampMs": timestamp,
        "precedesMessageId": latest_input.id,
        "systemReminder": {
            "type": REMINDER_TYPE,
            "message": contents,
            "gapText": gap_text,
            "gapMs": gap_ms,
            "timestamp": formatted,
            "timestampMs": timestamp,
            "precedesMessageId": latest_input.id,
        },
    });
    Some(TemporalGapSignal {
        contents,
        created_at_ms: timestamp - 1,
        accepted_at_ms: timestamp,
        attributes,
        metadata,
    })
}
