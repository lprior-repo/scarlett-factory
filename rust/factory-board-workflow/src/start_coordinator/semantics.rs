//! Board and work-item facts the start coordinator reads: which board a card
//! is on, whether it carries a pull request, which phase reviews pull
//! requests, and whether an external author is trusted.

use serde_json::Value;

use super::js::{get, nullish, read, str_of, truthy};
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

/// `hasPullRequest({ workItem })`: whether the work item holds a pull request
/// source. The filter visits every source, so a bad one throws even after a hit.
pub fn has_pull_request(work_item: &Value) -> Result<bool, Failure> {
    let sources = get(work_item, "sources");
    if nullish(sources) {
        return Ok(false);
    }
    let Some(sources) = sources.as_array() else {
        return Err(Failure::type_error(
            "((intermediate value) ?? []).filter is not a function",
        ));
    };
    let mut found = false;
    for source in sources {
        let source_type = read(Some(source), "sourceType")?;
        found |= source_type.and_then(Value::as_str) == Some("pull-request");
    }
    Ok(found)
}

fn grants(phase: &Value, tool: &str) -> Result<bool, Failure> {
    if str_of(get(phase, "kind")) != "working" {
        return Ok(false);
    }
    let runner = read(Some(phase), "runner")?;
    if str_of(read(runner, "context")?.unwrap_or(&Value::Null)) != "review" {
        return Ok(false);
    }
    Ok(get(phase, "tools")
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t.as_str() == Some(tool))))
}

/// `isPullRequestReviewPhase(board, stage)`: `stage` is the first phase that
/// grants `factory_review_source` in the review seat. Computing the board's
/// flow also asks every other phase until the self-review one for its grants.
pub fn is_pull_request_review_phase(board: &Value, stage: Option<&Value>) -> Result<bool, Failure> {
    let Some(phases) = get(board, "phases").as_object() else {
        return Ok(false);
    };
    let mut review = None;
    for (key, phase) in phases {
        if grants(phase, "factory_review_source")? {
            review = Some(key.as_str());
            break;
        }
    }
    for (key, phase) in phases {
        if Some(key.as_str()) != review
            && grants(phase, "factory_record_review_verdict")?
            && !grants(phase, "factory_review_source")?
        {
            break;
        }
    }
    Ok(review.is_some() && stage.and_then(Value::as_str) == review)
}

/// Whether `workItemSource(externalSource)` is a GitHub or GitLab issue or pull
/// request: the only sources whose author can be outside the write-access circle.
fn from_provider(source: &Value) -> bool {
    if !truthy(source) {
        return false;
    }
    match str_of(get(source, "integrationId")) {
        "gitlab" => true,
        "github" => str_of(get(source, "type")) != "dependabot-alert",
        _ => false,
    }
}

/// `externallyAuthoredWorkItem({ externalSource, metadata })`: written outside
/// the write-access circle and not vouched for.
pub fn externally_authored(external_source: &Value, metadata: &Value) -> bool {
    let trusted = get(metadata, "authorTrusted") == &Value::Bool(true)
        || get(metadata, "factoryAuthored") == &Value::Bool(true);
    from_provider(external_source) && !trusted
}
