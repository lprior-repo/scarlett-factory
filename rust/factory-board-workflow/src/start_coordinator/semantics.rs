//! Board and work-item facts the start coordinator reads: which board a card
//! is on, whether it carries a pull request, which phase reviews pull
//! requests, and whether an external author is trusted.

use serde_json::Value;

use super::js::{get, nullish, str_of, truthy};
use super::ports::Failure;

/// `item.board ?? "work"`.
pub fn board_for_work_item(item: &Value) -> Value {
    let board = get(item, "board");
    if nullish(board) {
        Value::String("work".to_string())
    } else {
        board.clone()
    }
}

/// `hasPullRequest({ workItem })`: the card's own `source` is unset here, so it
/// is whether the work item holds a pull request source.
pub fn has_pull_request(work_item: &Value) -> bool {
    get(work_item, "sources").as_array().is_some_and(|sources| {
        sources
            .iter()
            .any(|s| str_of(get(s, "sourceType")) == "pull-request")
    })
}

fn grants(phase: &Value, tool: &str) -> Result<bool, Failure> {
    if str_of(get(phase, "kind")) != "working" {
        return Ok(false);
    }
    let runner = get(phase, "runner");
    if nullish(runner) {
        return Err(Failure::type_error(
            "Cannot read properties of undefined (reading 'context')",
        ));
    }
    if str_of(get(runner, "context")) != "review" {
        return Ok(false);
    }
    Ok(get(phase, "tools")
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t.as_str() == Some(tool))))
}

/// `isPullRequestReviewPhase(board, stage)`: `stage` is the first phase that
/// grants `factory_review_source` in the review seat.
pub fn is_pull_request_review_phase(board: &Value, stage: Option<&Value>) -> Result<bool, Failure> {
    let Some(phases) = get(board, "phases").as_object() else {
        return Ok(false);
    };
    for (key, phase) in phases {
        if grants(phase, "factory_review_source")? {
            return Ok(stage.and_then(Value::as_str) == Some(key.as_str()));
        }
    }
    Ok(false)
}

/// `workItemSource(externalSource)`: the card source a provider source maps to.
pub fn work_item_source(source: &Value) -> &'static str {
    if !truthy(source) {
        return "manual";
    }
    let integration = str_of(get(source, "integrationId"));
    let is_pull_request = str_of(get(source, "type")) == "pull-request";
    match integration {
        "linear" => "linear-issue",
        "gitlab" if is_pull_request => "gitlab-pr",
        "gitlab" => "gitlab-issue",
        "jira" => "jira-issue",
        "incidentio" => "incidentio-follow-up",
        "vanta" => "vanta-vulnerability",
        "detail" => "detail-finding",
        "github" if str_of(get(source, "type")) == "dependabot-alert" => "github-dependabot-alert",
        "github" if is_pull_request => "github-pr",
        "github" => "github-issue",
        _ => "manual",
    }
}

/// `externallyAuthoredWorkItem({ externalSource, metadata })`: written outside
/// the write-access circle and not vouched for.
pub fn externally_authored(external_source: &Value, metadata: &Value) -> bool {
    let from_provider = matches!(
        work_item_source(external_source),
        "github-pr" | "github-issue" | "gitlab-pr" | "gitlab-issue"
    );
    let trusted = get(metadata, "authorTrusted") == &Value::Bool(true)
        || get(metadata, "factoryAuthored") == &Value::Bool(true);
    from_provider && !trusted
}
