//! Temporal-gap reminders. Port of `insertTemporalGapMarkers` and helpers in `@mastra/memory`
//! (`dist/src-CHDmfrJu.js`): `formatTemporalGap` at `:25816`, message timestamp helpers at
//! `:25852-25861`, marker planner at `:40751-40830`.
//!
//! The timestamp text (an `Intl.DateTimeFormat` call in the original) is injected by the caller, so
//! the planner stays pure. The caller emits the signal with id `__temporal_gap_<uuid>`, type
//! `reactive` and tag `system-reminder`.
//!
//! Timestamps are JS numbers (`f64`): `getMessagePartTimestamp` returns `new Date(createdAt).getTime()`
//! for a message without numeric part timestamps, which is `NaN` for an unparseable `createdAt`.
//! The planner then still emits a signal (`gapMs` is `NaN`, the text `NaN years later`) with an
//! `Invalid Date` timestamp, so NaN flows through here exactly as in the dist.

use serde_json::{Value, json};

const MINUTE_MS: f64 = 60_000.0;
const HOUR_MS: f64 = 60.0 * MINUTE_MS;
const DAY_MS: f64 = 24.0 * HOUR_MS;
const WEEK_MS: f64 = 7.0 * DAY_MS;
const MONTH_MS: f64 = 30.0 * DAY_MS;
const YEAR_MS: f64 = 365.0 * DAY_MS;
/// Gaps below this produce no reminder.
const MIN_GAP_MS: f64 = 600_000.0;
/// `TimeClip` bound: `new Date(x)` is invalid beyond ±8.64e15 ms.
const MAX_TIME_MS: f64 = 8.64e15;
const REMINDER_TYPE: &str = "temporal-gap";
const MARKER_PREFIX: &str = "__temporal_";
const GAP_ID_PREFIX: &str = "__temporal_gap_";

/// A message as the planner reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct TemporalMessage {
    pub id: String,
    pub created_at_ms: f64,
    /// `createdAt` of each part that carries a numeric one, in part order.
    pub part_created_at_ms: Vec<f64>,
    /// `content.metadata`.
    pub metadata: Value,
}

/// A reminder to emit.
#[derive(Clone, Debug, PartialEq)]
pub struct TemporalGapSignal {
    /// `__temporal_gap_`. The dist appends `crypto.randomUUID()`, which the caller supplies.
    pub id_prefix: &'static str,
    /// `reactive`, the dist's `type`.
    pub signal_type: &'static str,
    /// `system-reminder`, the dist's `tagName`.
    pub tag_name: &'static str,
    pub contents: String,
    /// Raw JS numbers; the caller builds `new Date(x)` from them, which clips per [`time_clip`].
    pub created_at_ms: f64,
    pub accepted_at_ms: f64,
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

/// `TimeClip`: the time value `new Date(x)` stores, or `NaN` when it is out of range.
pub fn time_clip(ms: f64) -> f64 {
    if !ms.is_finite() || ms.abs() > MAX_TIME_MS {
        return f64::NAN;
    }
    ms.trunc() + 0.0
}

/// `formatTemporalTimestamp(new Date(ms))`: `Invalid Date` when the clipped time value is `NaN`,
/// otherwise `render` of the whole-millisecond value. `render` is the `Intl.DateTimeFormat` call.
pub fn format_timestamp_text(ms: f64, render: &dyn Fn(i64) -> String) -> String {
    let clipped = time_clip(ms);
    if clipped.is_nan() {
        return "Invalid Date".to_owned();
    }
    render(clipped as i64)
}

/// JavaScript `Number` to string for the integral and non-finite values the planner formats:
/// `NaN`, `Infinity`, plain digits below 1e21 and `1e+21`-style exponent form above.
fn js_number_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value.abs() < 1e21 {
        return format!("{value:.0}");
    }
    let exponent = format!("{value:e}");
    match exponent.split_once('e') {
        Some((mantissa, exp)) if !exp.starts_with('-') => format!("{mantissa}e+{exp}"),
        Some((mantissa, exp)) => format!("{mantissa}e{exp}"),
        None => exponent,
    }
}

/// A JS number as `JSON.stringify` writes it: integral values in safe range as integers, `NaN` and
/// infinities as `null`.
fn js_number(value: f64) -> Value {
    const MAX_SAFE: f64 = 9_007_199_254_740_992.0;
    if value.fract() == 0.0 && value.abs() <= MAX_SAFE {
        return Value::from(value as i64);
    }
    Value::from(value)
}

fn unit(value: f64, name: &str) -> String {
    let plural = if value == 1.0 { "" } else { "s" };
    format!("{} {name}{plural}", js_number_text(value))
}

/// `formatTemporalGap`: relative gap text, or `None` under ten minutes. `NaN` falls through every
/// comparison and formats as `NaN years later`, as in the dist.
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

/// `getMessagePartTimestamp`: first or last numeric part timestamp, else the message's `createdAt`.
fn part_timestamp_ms(message: &TemporalMessage, first: bool) -> f64 {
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
