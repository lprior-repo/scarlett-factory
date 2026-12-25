use serde_json::Value;

const CYBER_STOP_CATEGORY: &str = "cyber";
const CONTENT_FILTER_FINISH: &str = "content-filter";

pub const CONTINUE_REASON: &str = "continue";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputStepAction {
    PassThrough,
    AbortAndRetry,
}

pub fn process_output_step(
    finish_reason: Option<&str>,
    provider_metadata: Option<&Value>,
    retry_count: u64,
) -> OutputStepAction {
    if retry_count > 0 || !is_cyber_stop_refusal(finish_reason, provider_metadata) {
        return OutputStepAction::PassThrough;
    }
    OutputStepAction::AbortAndRetry
}

fn is_cyber_stop_refusal(finish_reason: Option<&str>, provider_metadata: Option<&Value>) -> bool {
    if finish_reason != Some(CONTENT_FILTER_FINISH) {
        return false;
    }
    match provider_metadata {
        Some(Value::Object(namespaces)) => namespaces.values().any(has_cyber_stop_details),
        Some(Value::Array(namespaces)) => namespaces.iter().any(has_cyber_stop_details),
        _ => false,
    }
}

fn has_cyber_stop_details(namespace: &Value) -> bool {
    namespace
        .get("stopDetails")
        .and_then(Value::as_object)
        .and_then(|details| details.get("category"))
        .and_then(Value::as_str)
        .is_some_and(|category| category.to_lowercase() == CYBER_STOP_CATEGORY)
}
