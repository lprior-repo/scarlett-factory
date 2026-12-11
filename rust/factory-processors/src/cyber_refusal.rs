use serde_json::Value;

const CYBER_POLICY_ERROR_CODE: &str = "cyber_policy";
const CYBER_REFUSAL_MESSAGE: &str = "this content was flagged for possible cybersecurity risk";
const CYBER_STOP_CATEGORY: &str = "cyber";
const CONTENT_FILTER_FINISH: &str = "content-filter";

pub const CONTINUE_REASON: &str = "continue";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApiErrorRecovery {
    Pass,
    RetryWithContinue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputStepAction {
    PassThrough,
    AbortAndRetry,
}

pub fn process_api_error(error: &Value, retry_count: u64) -> ApiErrorRecovery {
    if retry_count > 0 || !visit_error(error) {
        return ApiErrorRecovery::Pass;
    }
    ApiErrorRecovery::RetryWithContinue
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

fn visit_error(candidate: &Value) -> bool {
    let Some(record) = candidate.as_object() else {
        return false;
    };
    if record
        .get("code")
        .and_then(Value::as_str)
        .is_some_and(|code| code.to_lowercase() == CYBER_POLICY_ERROR_CODE)
    {
        return true;
    }
    if record
        .get("message")
        .and_then(Value::as_str)
        .is_some_and(|message| message.to_lowercase().contains(CYBER_REFUSAL_MESSAGE))
    {
        return true;
    }
    let parsed_body = record
        .get("responseBody")
        .and_then(Value::as_str)
        .and_then(|body| serde_json::from_str::<Value>(body).ok());
    ["error", "response", "data"]
        .iter()
        .any(|key| record.get(*key).is_some_and(visit_error))
        || parsed_body.as_ref().is_some_and(visit_error)
        || record.get("cause").is_some_and(visit_error)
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
