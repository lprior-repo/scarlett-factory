//! Decision list query: status filter, page size and keyset cursor (`routes/contracts.js`
//! `decisionQuerySchema`, `routes/decision-wire.js` `encodeDecisionCursor`).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

const STATUSES: [&str; 8] = [
    "pending",
    "proposed",
    "dismissed",
    "superseded",
    "leased",
    "retry",
    "succeeded",
    "failed",
];
const DEFAULT_LIMIT: u32 = 25;
const MAX_LIMIT: u32 = 50;

/// Keyset position: the last decision of the previous page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub created_at: DateTime<Utc>,
    pub id: String,
}

/// A parsed, validated decision list query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionQuery {
    /// `None` means every status. Order is first-seen, deduplicated.
    pub statuses: Option<Vec<&'static str>>,
    pub limit: u32,
    pub before: Option<Cursor>,
}

/// The raw query-string values, before parsing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawDecisionQuery {
    pub statuses: Option<String>,
    pub limit: Option<String>,
    pub before: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidCursor;

/// Parses a raw query. Only an undecodable cursor is an error; unknown statuses are dropped and a
/// bad limit falls back to the default, as the JS schema does.
pub fn parse_decision_query(raw: &RawDecisionQuery) -> Result<DecisionQuery, InvalidCursor> {
    Ok(DecisionQuery {
        statuses: parse_statuses(raw.statuses.as_deref()),
        limit: parse_limit(raw.limit.as_deref()),
        before: parse_cursor(raw.before.as_deref())?,
    })
}

fn parse_statuses(value: Option<&str>) -> Option<Vec<&'static str>> {
    let value = value.filter(|v| !v.is_empty())?;
    let mut statuses: Vec<&'static str> = Vec::new();
    for part in value.split(',') {
        let trimmed = part.trim();
        if let Some(known) = STATUSES.iter().find(|s| **s == trimmed)
            && !statuses.contains(known)
        {
            statuses.push(known);
        }
    }
    (!statuses.is_empty()).then_some(statuses)
}

/// `Number.parseInt(value, 10)` semantics for the prefix, clamped to `1..=MAX_LIMIT`.
fn parse_limit(value: Option<&str>) -> u32 {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return DEFAULT_LIMIT;
    };
    let trimmed = value.trim_start();
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let run: String = digits.chars().take_while(char::is_ascii_digit).collect();
    if run.is_empty() {
        return DEFAULT_LIMIT;
    }
    let magnitude: i64 = run.parse().unwrap_or(i64::MAX);
    let parsed = if negative { -magnitude } else { magnitude };
    let clamped = parsed.clamp(1, i64::from(MAX_LIMIT));
    u32::try_from(clamped).unwrap_or(DEFAULT_LIMIT)
}

fn parse_cursor(value: Option<&str>) -> Result<Option<Cursor>, InvalidCursor> {
    let Some(value) = value.filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| InvalidCursor)?;
    let decoded: Value = serde_json::from_slice(&bytes).map_err(|_| InvalidCursor)?;
    let pair = decoded
        .as_array()
        .filter(|a| a.len() == 2)
        .ok_or(InvalidCursor)?;
    let (Some(iso), Some(id)) = (pair[0].as_str(), pair[1].as_str()) else {
        return Err(InvalidCursor);
    };
    let created_at = DateTime::parse_from_rfc3339(iso)
        .map_err(|_| InvalidCursor)?
        .with_timezone(&Utc);
    if !is_uuid(id) {
        return Err(InvalidCursor);
    }
    Ok(Some(Cursor {
        created_at,
        id: id.to_owned(),
    }))
}

/// The `UUID_PATTERN` contract: 8-4-4-4-12 hex digits.
pub fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    groups.len() == 5
        && groups
            .iter()
            .zip(lengths)
            .all(|(group, len)| group.len() == len && group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `encodeDecisionCursor`: base64url (no padding) of `[createdAt ISO, id]`.
pub fn encode_decision_cursor(created_at: DateTime<Utc>, id: &str) -> String {
    let iso = created_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    URL_SAFE_NO_PAD.encode(json!([iso, id]).to_string())
}

impl DecisionQuery {
    /// The parsed query as the JS schema's output object.
    pub fn to_json(&self) -> Value {
        let mut object = serde_json::Map::new();
        if let Some(statuses) = &self.statuses {
            object.insert("statuses".to_owned(), json!(statuses));
        }
        object.insert("limit".to_owned(), json!(self.limit));
        if let Some(cursor) = &self.before {
            object.insert(
                "before".to_owned(),
                json!({
                    "createdAt": cursor.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                    "id": cursor.id,
                }),
            );
        }
        Value::Object(object)
    }
}
