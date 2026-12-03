//! Factory attention cursors shared by listing and bulk receipt writes.

use base64::{Engine, engine::general_purpose};
use serde_json::Value;

use super::factory_decision_query::{MILLIS_PER_DAY, date_millis, decode_base64url};
use super::factory_projects::is_uuid;

/// `Date`'s representable range: ±8.64e15 milliseconds from the epoch.
pub(super) const DATE_LIMIT_MS: i64 = 8_640_000_000_000_000;

/// Attention kinds in `attentionKindSchema` order; each kind has its own provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Deserialize), serde(rename_all = "kebab-case"))]
pub(super) enum AttentionKind {
    AutomationFailed,
    AutomationProposed,
    AgentWaiting,
}

impl AttentionKind {
    pub(super) const ALL: [Self; 3] = [
        Self::AutomationFailed,
        Self::AutomationProposed,
        Self::AgentWaiting,
    ];

    pub(super) fn wire(self) -> &'static str {
        match self {
            Self::AutomationFailed => "automation-failed",
            Self::AutomationProposed => "automation-proposed",
            Self::AgentWaiting => "agent-waiting",
        }
    }

    pub(super) fn from_wire(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.wire() == value)
    }

    pub(super) fn slot(self) -> usize {
        self as usize
    }
}

/// A `[occurredAt, id]` stream position. The time is always inside `Date`'s range, as the
/// original's `Date` values are; construction fails otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(serde::Deserialize))]
pub(super) struct Position {
    #[cfg_attr(test, serde(rename = "occurredMs"))]
    millis: i64,
    id: String,
}

impl Position {
    pub(super) fn new(millis: i64, id: String) -> Option<Self> {
        (millis.unsigned_abs() <= DATE_LIMIT_MS as u64).then_some(Self { millis, id })
    }

    pub(super) fn millis(&self) -> i64 {
        self.millis
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }
}
/// `encodeAttentionCursor`: a JSON object in the order given, `null` for a kind without a
/// position, base64url without padding. Callers pass each kind at most once.
pub(super) fn encode_attention_cursor(cursors: &[(AttentionKind, Option<&Position>)]) -> String {
    let mut json = String::from("{");
    cursors
        .iter()
        .enumerate()
        .for_each(|(index, (kind, position))| {
            if index > 0 {
                json.push(',');
            }
            push_json_string(&mut json, kind.wire());
            json.push(':');
            match position {
                None => json.push_str("null"),
                Some(position) => {
                    json.push('[');
                    push_json_string(&mut json, &iso_millis(position.millis));
                    json.push(',');
                    push_json_string(&mut json, &position.id);
                    json.push(']');
                }
            }
        });
    json.push('}');
    general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes())
}
/// A `before` value the original rejects with `invalid_cursor`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct InvalidAttentionCursor;

/// The parsed `before` cursor. A kind is absent (not requested), active from the start (`null`),
/// or resumes at a position.
#[derive(Debug, Default)]
pub(super) struct AttentionCursor {
    slots: [Option<Option<Position>>; 3],
}

impl AttentionCursor {
    /// The original's `before.has(kind)`.
    pub(super) fn contains(&self, kind: AttentionKind) -> bool {
        self.slots[kind.slot()].is_some()
    }

    /// The original's `before.get(kind)`: `None` for an active kind from its start.
    pub(super) fn incoming(&self, kind: AttentionKind) -> Option<&Position> {
        self.slots[kind.slot()].as_ref().and_then(Option::as_ref)
    }
}

/// `attentionCursorSchema`: a missing or empty value is no cursor. A JSON array is the legacy
/// single `automation-failed` position.
pub(super) fn parse_attention_cursor(
    value: Option<&str>,
) -> Result<Option<AttentionCursor>, InvalidAttentionCursor> {
    let Some(value) = value.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let decoded = decode_base64url(value).ok_or(InvalidAttentionCursor)?;
    let decoded: Value = serde_json::from_str(&String::from_utf8_lossy(&decoded))
        .map_err(|_| InvalidAttentionCursor)?;
    match &decoded {
        Value::Array(_) => {
            let position = parse_stream_position(&decoded).ok_or(InvalidAttentionCursor)?;
            let mut cursor = AttentionCursor::default();
            cursor.slots[AttentionKind::AutomationFailed.slot()] = Some(Some(position));
            Ok(Some(cursor))
        }
        Value::Object(entries) => {
            if entries.is_empty() {
                return Err(InvalidAttentionCursor);
            }
            entries
                .iter()
                .try_fold(AttentionCursor::default(), |mut cursor, (key, value)| {
                    let kind = AttentionKind::from_wire(key).ok_or(InvalidAttentionCursor)?;
                    let position = match value {
                        Value::Null => None,
                        value => Some(parse_stream_position(value).ok_or(InvalidAttentionCursor)?),
                    };
                    cursor.slots[kind.slot()] = Some(position);
                    Ok(cursor)
                })
                .map(Some)
        }
        _ => Err(InvalidAttentionCursor),
    }
}

/// `parseAttentionStreamPosition`: `[time, id]`, both strings, a valid UUID, and a valid date.
fn parse_stream_position(value: &Value) -> Option<Position> {
    let Value::Array(parts) = value else {
        return None;
    };
    let [Value::String(time), Value::String(id)] = parts.as_slice() else {
        return None;
    };
    if !is_uuid(id) {
        return None;
    }
    Position::new(date_millis(time)?, id.clone())
}

/// `JSON.stringify` for a string: escapes quotes, backslashes and control characters only.
fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    value.chars().for_each(|c| match c {
        '"' => out.push_str("\\\""),
        '\\' => out.push_str("\\\\"),
        '\u{8}' => out.push_str("\\b"),
        '\u{c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if (c as u32) < 0x20 => {
            out.push_str("\\u00");
            out.push(if (c as u32) < 0x10 { '0' } else { '1' });
            out.push(char::from(b"0123456789abcdef"[(c as usize) & 0x0f]));
        }
        c => out.push(c),
    });
    out.push('"');
}

/// `Date.prototype.toISOString` for a time inside `Date`'s range.
pub(super) fn iso_millis(millis: i64) -> String {
    let days = millis.div_euclid(MILLIS_PER_DAY);
    let within_day = millis.rem_euclid(MILLIS_PER_DAY);
    let (year, month, day) = civil_from_days(days);
    let year = if (0..=9_999).contains(&year) {
        format!("{year:04}")
    } else {
        let sign = if year < 0 { '-' } else { '+' };
        format!("{sign}{:06}", year.unsigned_abs())
    };
    let hour = within_day / 3_600_000;
    let minute = within_day / 60_000 % 60;
    let second = within_day / 1_000 % 60;
    let milli = within_day % 1_000;
    format!("{year}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milli:03}Z")
}

/// Howard Hinnant's `civil_from_days`, exact across `Date`'s full range.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
