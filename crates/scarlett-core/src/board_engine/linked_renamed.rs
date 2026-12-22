use serde_json::Value;

use crate::board_engine::requested_decision::{RequestedDecision, WorkItemSource};

pub struct LinearCandidate<'a> {
    pub integration_id: Option<&'a str>,
    pub linear_issue_id: Option<&'a str>,
    pub terminal: bool,
}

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
