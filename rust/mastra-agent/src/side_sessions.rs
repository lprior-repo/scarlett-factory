//! Port of the pure parts of `tools/side-sessions.js`: last-report summaries, newest
//! notification selection, the item label shown for a side session, and its state.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::Value;

/// A session notification as the side-session listing reads it.
#[derive(Debug, Clone)]
pub struct SessionNotification {
    pub kind: String,
    pub created_at: DateTime<Utc>,
    /// `attributes["from-session"]`, when present.
    pub from_session: Option<String>,
}

/// The most recent report of a side session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastReport {
    pub kind: String,
    /// ISO-8601 UTC with millisecond precision, as JavaScript `Date#toISOString` writes it.
    pub at: String,
}

/// Summarizes a notification as a last report, `None` when there is no notification.
pub fn last_report(record: Option<&SessionNotification>) -> Option<LastReport> {
    record.map(|r| LastReport {
        kind: r.kind.clone(),
        at: r.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// The newest record that matches. A later record only wins when strictly newer, so the
/// first of equal timestamps is kept.
pub fn newest_notification(
    records: &[SessionNotification],
    mut matches: impl FnMut(&SessionNotification) -> bool,
) -> Option<&SessionNotification> {
    let mut found: Option<&SessionNotification> = None;
    for record in records {
        if matches(record) && found.is_none_or(|f| record.created_at > f.created_at) {
            found = Some(record);
        }
    }
    found
}

/// The number a person sees on a card: the first non-null of the work item's `number`,
/// `githubIssueNumber`, `githubPullRequestNumber`, then the card's own `cardNumber`.
/// Only a numeric value counts.
pub fn work_item_number(
    work_item_metadata: Option<&Value>,
    card_metadata: Option<&Value>,
) -> Option<f64> {
    let candidates = [
        work_item_metadata.and_then(|m| m.get("number")),
        work_item_metadata.and_then(|m| m.get("githubIssueNumber")),
        work_item_metadata.and_then(|m| m.get("githubPullRequestNumber")),
        card_metadata.and_then(|m| m.get("cardNumber")),
    ];
    let chosen = candidates
        .into_iter()
        .flatten()
        .find(|value| !value.is_null())?;
    chosen.as_f64()
}

/// The label a side session shows for its work item: `#<number>`, else the item id.
pub fn item_label(
    id: &str,
    work_item_metadata: Option<&Value>,
    card_metadata: Option<&Value>,
) -> String {
    match work_item_number(work_item_metadata, card_metadata) {
        Some(number) => format!("#{}", js_number(number)),
        None => id.to_owned(),
    }
}

/// JavaScript's rendering of an integral number (no fractional part, no exponent for normal sizes).
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

/// A side session's state: `parked` when parked, or when it is idle after a blocked report;
/// otherwise `running` or `idle`.
pub fn side_session_state(is_parked: bool, running: bool, last_kind: Option<&str>) -> &'static str {
    if is_parked || (!running && last_kind == Some("blocked")) {
        "parked"
    } else if running {
        "running"
    } else {
        "idle"
    }
}
