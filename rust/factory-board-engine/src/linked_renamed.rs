//! `#linearCardByIssueId`: the card a Linear decision reaches when its source key changed. The
//! dispatcher finds it among the project's shared cards by the Linear issue id in its metadata, so a
//! renamed issue keeps its card. Storage reads and the terminal check stay with the caller.

use serde_json::Value;

use crate::requested_decision::{RequestedDecision, WorkItemSource};

/// A shared card as the lookup reads it.
pub struct LinearCandidate<'a> {
    /// `externalSource.integrationId`.
    pub integration_id: Option<&'a str>,
    /// `workItem.metadata.linearIssueId`.
    pub linear_issue_id: Option<&'a str>,
    /// `isTerminalWorkItem(boards, card)`.
    pub terminal: bool,
}

/// Index of the card the dispatcher reaches: the first unfinished match, else the first match.
/// `None` unless the decision is a Linear issue carrying a string `linearIssueId`.
pub fn linear_card_by_issue_id(
    decision: &RequestedDecision,
    cards: &[LinearCandidate<'_>],
) -> Option<usize> {
    if decision.source != WorkItemSource::LinearIssue {
        return None;
    }
    let issue_id = decision
        .metadata
        .as_ref()?
        .get("linearIssueId")
        .and_then(Value::as_str)?;
    let is_match = |card: &LinearCandidate<'_>| {
        card.integration_id == Some("linear") && card.linear_issue_id == Some(issue_id)
    };
    let mut first = None;
    for (index, card) in cards.iter().enumerate() {
        if !is_match(card) {
            continue;
        }
        if !card.terminal {
            return Some(index);
        }
        first.get_or_insert(index);
    }
    first
}
