//! Rejections: the reason is cut to the limit in UTF-16 units (`slice(0, 512)`), and
//! a stale answer tells the caller where the card is now.

use super::request::current_stage;

/// The longest rejection reason kept, in UTF-16 code units.
pub const MAX_REJECTION_REASON: usize = 512;
/// The reason the commit gives when it lost a race on the card's revision.
pub const REVISION_CONFLICT_REASON: &str =
    "The work item changed before this transition committed.";

/// A rejected transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub transition_id: String,
    pub item_id: String,
    pub code: String,
    pub reason: String,
}

/// Builds a rejection, cutting its reason to {@link MAX_REJECTION_REASON} UTF-16 units.
pub fn rejection(transition_id: &str, item_id: &str, code: &str, reason: &str) -> Rejection {
    Rejection {
        transition_id: transition_id.to_owned(),
        item_id: item_id.to_owned(),
        code: code.to_owned(),
        reason: truncate_utf16(reason, MAX_REJECTION_REASON),
    }
}

/// The card's position as a stale answer reports it.
pub struct CurrentPosition<'a> {
    pub revision: u64,
    pub stages: &'a [String],
}

/// A stale rejection that names where the card is now (`staleRejection`).
pub fn stale_rejection(
    transition_id: &str,
    item_id: &str,
    current: &CurrentPosition<'_>,
) -> Rejection {
    let stage = current_stage(current.stages)
        .map(str::to_owned)
        .unwrap_or_else(|| current.stages.join(", "));
    let revision = current.revision;
    rejection(
        transition_id,
        item_id,
        "stale",
        &format!(
            "The card changed (now revision {revision}, in {stage}). Retry with expectedRevision {revision} if the move still applies."
        ),
    )
}

/// Whether a rejection is the commit losing a race on the card's revision
/// (`isRevisionConflict`); a policy's own `stale` is not one.
pub fn is_revision_conflict(rejection: &Rejection) -> bool {
    rejection.code == "stale" && rejection.reason == REVISION_CONFLICT_REASON
}

/// The longest prefix of `text` within `max` UTF-16 code units. A character that would
/// straddle the limit is dropped whole; JS would keep its high surrogate alone, which a
/// Rust string cannot hold.
fn truncate_utf16(text: &str, max: usize) -> String {
    let mut out = String::new();
    let mut units = 0;
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > max {
            break;
        }
        out.push(ch);
    }
    out
}
