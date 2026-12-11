use super::request::current_stage;

pub const MAX_REJECTION_REASON: usize = 512;
pub const REVISION_CONFLICT_REASON: &str =
    "The work item changed before this transition committed.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub transition_id: String,
    pub item_id: String,
    pub code: String,
    pub reason: String,
}

pub fn rejection(transition_id: &str, item_id: &str, code: &str, reason: &str) -> Rejection {
    Rejection {
        transition_id: transition_id.to_owned(),
        item_id: item_id.to_owned(),
        code: code.to_owned(),
        reason: truncate_utf16(reason, MAX_REJECTION_REASON),
    }
}

pub struct CurrentPosition<'a> {
    pub revision: u64,
    pub stages: &'a [String],
}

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

pub fn is_revision_conflict(rejection: &Rejection) -> bool {
    rejection.code == "stale" && rejection.reason == REVISION_CONFLICT_REASON
}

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
