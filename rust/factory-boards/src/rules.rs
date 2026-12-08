//! Board-level code behaviour as `buildBoard()` validates it: `tools` (tool rules) and `events`
//! (integration handlers). The rules are kept on the board for `mergeCodeBehaviour`; nothing here
//! runs a handler. Messages and check order follow `validateToolRules`/`validateEventRules`.

use crate::board::{BoardResult, refuse};
use crate::decl::{Callable, EventRulesDecl, Handler, ToolRuleDecl};

const FACTORY_GITHUB_EVENTS: &[&str] = &[
    "issueOpened",
    "issueEdited",
    "issueClosed",
    "issueReopened",
    "issueCommentCreated",
    "issueCommentEdited",
    "issueCommentDeleted",
    "pullRequestOpened",
    "pullRequestUpdated",
    "pullRequestCommentCreated",
    "pullRequestReviewRequested",
    "pullRequestReviewSubmitted",
    "pullRequestMerged",
    "pullRequestClosed",
    "pullRequestReopened",
];
const FACTORY_GITLAB_EVENTS: &[&str] = &[
    "issueOpened",
    "issueUpdated",
    "issueClosed",
    "issueReopened",
    "issueCommented",
    "mergeRequestOpened",
    "mergeRequestUpdated",
    "mergeRequestCommented",
    "mergeRequestMerged",
    "mergeRequestClosed",
];
const FACTORY_LINEAR_EVENTS: &[&str] = &["issueObserved", "issueClosed"];
const FACTORY_JIRA_EVENTS: &[&str] = &["issueObserved", "issueClosed"];
const FACTORY_INCIDENTIO_EVENTS: &[&str] = &["followUpObserved", "followUpClosed"];

/// `BOARD_EVENT_NAMES` of the original, by integration.
fn known_events(integration: &str) -> Option<&'static [&'static str]> {
    match integration {
        "github" => Some(FACTORY_GITHUB_EVENTS),
        "gitlab" => Some(FACTORY_GITLAB_EVENTS),
        "linear" => Some(FACTORY_LINEAR_EVENTS),
        "jira" => Some(FACTORY_JIRA_EVENTS),
        "incidentio" => Some(FACTORY_INCIDENTIO_EVENTS),
        _ => None,
    }
}

/// `IDENTIFIER_RE` of the original: `/^[a-z0-9][a-z0-9_-]*$/i`.
fn is_tool_name_shape(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts = bytes.next().is_some_and(|b| b.is_ascii_alphanumeric());
    starts && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `validateToolRules`: a tool name, then `{ onResult }` with a function, nothing else.
pub(crate) fn validate_tool_rules(tools: Option<&[ToolRuleDecl]>) -> BoardResult<()> {
    for rule in tools.unwrap_or_default() {
        let name = rule.name.as_str();
        if name.is_empty() || name.len() > 128 || !is_tool_name_shape(name) {
            return refuse(format!("Tool rule \"{name}\" has an invalid tool name."));
        }
        if rule.unknown_keys {
            return refuse(format!(
                "Tool rule \"{name}\" must be an object with only onResult."
            ));
        }
        if rule.on_result != Some(Callable::Function) {
            return refuse(format!(
                "Tool rule \"{name}\" must declare an onResult function."
            ));
        }
    }
    Ok(())
}

/// `validateEventRules`: each integration is known, each named event is one of its events, and
/// each handler is a function or `null`.
pub(crate) fn validate_event_rules(events: Option<&[EventRulesDecl]>) -> BoardResult<()> {
    for rules in events.unwrap_or_default() {
        let integration = rules.integration.as_str();
        let Some(known) = known_events(integration) else {
            return refuse(format!(
                "Board events name unknown integration \"{integration}\"."
            ));
        };
        let Some(handlers) = &rules.handlers else {
            continue;
        };
        for (event, handler) in handlers {
            if !known.contains(&event.as_str()) {
                return refuse(format!(
                    "Board events for \"{integration}\" name unknown event \"{event}\"."
                ));
            }
            if *handler == Some(Handler::Other) {
                return refuse(format!(
                    "Board event handler \"{integration}.{event}\" must be a function or null."
                ));
            }
        }
    }
    Ok(())
}
