use serde_json::Value;

use super::js::{get, nullish, read};
use super::ports::Failure;

pub fn board_for_work_item(item: &Value) -> Value {
    let board = get(item, "board");
    if nullish(board) {
        Value::String("work".to_string())
    } else {
        board.clone()
    }
}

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
    if get(phase, "kind").as_str() != Some("working") {
        return Ok(false);
    }
    let runner = read(Some(phase), "runner")?;
    if read(runner, "context")?.and_then(Value::as_str) != Some("review") {
        return Ok(false);
    }
    Ok(get(phase, "tools")
        .as_array()
        .is_some_and(|tools| tools.iter().any(|t| t.as_str() == Some(tool))))
}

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

fn from_provider(source: &Value) -> bool {
    match get(source, "integrationId").as_str() {
        Some("gitlab") => true,
        Some("github") => get(source, "type").as_str() != Some("dependabot-alert"),
        _ => false,
    }
}

pub fn externally_authored(external_source: &Value, metadata: &Value) -> bool {
    let trusted = get(metadata, "authorTrusted") == &Value::Bool(true)
        || get(metadata, "factoryAuthored") == &Value::Bool(true);
    from_provider(external_source) && !trusted
}
