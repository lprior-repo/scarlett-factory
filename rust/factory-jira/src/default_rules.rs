use serde_json::{Value, json};

use crate::issue_ingress::IngressIssue;

pub const JIRA_ISSUE_SOURCE: &str = "jira-issue";

#[derive(Debug, Clone, PartialEq)]
pub struct IntakeTarget {
    pub board: Value,
    pub initial_phase: String,
}

#[derive(Debug, Clone, Copy)]
pub struct ObservedContext<'a> {
    pub ingress_id: &'a str,
    pub issue: &'a IngressIssue,
    pub item_present: bool,
    pub intake: Option<&'a IntakeTarget>,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureTarget {
    pub phase: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardClosure {
    pub board_title: String,
    pub item_terminal: bool,
    pub completed: ClosureTarget,
    pub canceled: ClosureTarget,
}

#[derive(Debug, Clone, Copy)]
pub struct ClosedContext<'a> {
    pub ingress_id: &'a str,
    pub issue: &'a IngressIssue,
    pub item_source: Option<&'a str>,
    pub board: Option<&'a Value>,
    pub closure: Option<&'a BoardClosure>,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleEvent {
    IssueObserved,
    IssueClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    Completed,
    Canceled,
}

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
