//! Port of `integrations/jira/default-rules.js` (`issueObserved`, `issueClosed`) and of the
//! board-event mapping in `integrations/jira/rules.js` (`boardEventFor`).
//!
//! Each rule returns the decision the original returns, as JSON, or `None` where the original
//! returns `undefined` (no decision). The rule engine that runs them is not ported.

use serde_json::{Value, json};

use crate::issue_ingress::IngressIssue;

/// The item `source` the Jira rules act on.
pub const JIRA_ISSUE_SOURCE: &str = "jira-issue";

/// The intake target an observed issue is filed under.
#[derive(Debug, Clone, PartialEq)]
pub struct IntakeTarget {
    pub board: Value,
    pub initial_phase: String,
}

/// Context of `issueObserved`. `item_present` is whether a linked work item already exists.
#[derive(Debug, Clone, Copy)]
pub struct ObservedContext<'a> {
    pub ingress_id: &'a str,
    pub issue: &'a IngressIssue,
    pub item_present: bool,
    pub intake: Option<&'a IntakeTarget>,
}

/// `jiraIssueObserved`: files an issue that has no card yet, on the intake board's first phase.
pub fn issue_observed(ctx: &ObservedContext<'_>) -> Option<Value> {
    if ctx.item_present {
        return None;
    }
    let intake = ctx.intake?;
    let issue = ctx.issue;
    let assignees: Vec<&str> = issue.assignee.as_deref().into_iter().collect();
    Some(json!({
        "type": "upsertLinkedWorkItem",
        "idempotencyKey": format!("{}:issue-triage", ctx.ingress_id),
        "board": intake.board,
        "source": JIRA_ISSUE_SOURCE,
        "sourceKey": issue.id,
        "title": issue.title,
        "url": issue.url,
        "stage": intake.initial_phase,
        "metadata": {
            "identifier": issue.identifier,
            "issueRef": issue.id,
            "sourceCreatedAt": issue.created_at,
            "state": issue.state,
            "stateType": issue.state_type,
            "priority": issue.priority_label,
            "project": issue.project,
            "site": issue.site,
            "assignee": issue.assignee,
            "assignees": assignees,
            "creator": issue.author,
            "author": issue.author,
            "labels": issue.labels,
            "createdAt": issue.created_at,
            "updatedAt": issue.updated_at,
        },
    }))
}

/// A closure target: the phase a card moves to and its display title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureTarget {
    pub phase: String,
    pub title: String,
}

/// The board's closure plan for a linked card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardClosure {
    pub board_title: String,
    pub item_terminal: bool,
    pub completed: ClosureTarget,
    pub canceled: ClosureTarget,
}

/// Context of `issueClosed`. `item_source` is the linked item's source, `None` without an item.
#[derive(Debug, Clone, Copy)]
pub struct ClosedContext<'a> {
    pub ingress_id: &'a str,
    pub issue: &'a IngressIssue,
    pub item_source: Option<&'a str>,
    pub board: Option<&'a Value>,
    pub closure: Option<&'a BoardClosure>,
}

/// `jiraIssueClosed`: a completed or canceled issue moves its linked card to the matching closure
/// phase. A terminal card, a card on another source, or a missing board or plan gets no decision.
pub fn issue_closed(ctx: &ClosedContext<'_>) -> Option<Value> {
    if ctx.item_source != Some(JIRA_ISSUE_SOURCE) {
        return None;
    }
    let board = ctx.board.filter(|board| !board.is_null())?;
    let closure = ctx.closure.filter(|closure| !closure.item_terminal)?;
    let state_type = ctx.issue.state_type.as_str();
    if state_type != "completed" && state_type != "canceled" {
        return None;
    }
    let canceled = state_type == "canceled";
    let target = if canceled {
        &closure.canceled
    } else {
        &closure.completed
    };
    let verb = if canceled { "canceled" } else { "completed" };
    let identifier = &ctx.issue.identifier;
    let board_title = &closure.board_title;
    Some(json!({
        "type": "transition",
        "idempotencyKey": format!("{}:issue-closed", ctx.ingress_id),
        "board": board,
        "stage": target.phase,
        "message": {
            "text": format!(
                "Jira issue {identifier} was {verb}; this {board_title} card was moved to {}.",
                target.title
            ),
        },
        "event": {
            "type": "work_item.closed",
            "reason": if canceled { "canceled" } else { "completed" },
        },
    }))
}

/// The rule events the Jira adapter reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEvent {
    IssueObserved,
    IssueClosed,
}

/// The close reason of a `work_item.closed` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Completed,
    Canceled,
}

/// The board event a sync reports, as `boardEventFor` decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardEvent {
    Opened,
    Closed(CloseReason),
}

impl BoardEvent {
    pub fn to_value(self) -> Value {
        match self {
            BoardEvent::Opened => json!({ "type": "work_item.opened" }),
            BoardEvent::Closed(reason) => json!({
                "type": "work_item.closed",
                "reason": reason.as_str(),
            }),
        }
    }
}

impl CloseReason {
    pub fn as_str(self) -> &'static str {
        match self {
            CloseReason::Completed => "completed",
            CloseReason::Canceled => "canceled",
        }
    }
}

/// `boardEventFor`: a close event reports its reason from the issue's state type alone (canceled
/// when it is `canceled`, otherwise completed). Otherwise a first sighting opens the item and later
/// sightings of an open issue report nothing.
pub fn board_event_for(
    event: RuleEvent,
    issue_state_type: &str,
    item_present: bool,
) -> Option<BoardEvent> {
    match event {
        RuleEvent::IssueClosed => Some(BoardEvent::Closed(if issue_state_type == "canceled" {
            CloseReason::Canceled
        } else {
            CloseReason::Completed
        })),
        RuleEvent::IssueObserved => (!item_present).then_some(BoardEvent::Opened),
    }
}
