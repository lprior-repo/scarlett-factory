//! `PlanRejectionAbortProcessor.processInputStep` from
//! `@mastra/code-sdk/dist/processors/plan-rejection-abort.js`.
//!
//! Aborts the step when the most recent assistant message carries a `submit_plan` rejection
//! that has no feedback to revise against: the run then waits for the user's next message.
//! Only the last assistant message is inspected, as in the dist.

use serde_json::Value;

/// Abort reason the dist passes to `abort(...)`.
pub const PLAN_REJECTED_ABORT: &str = "Plan rejected by user — no further response needed";

const PLAN_REJECTED_PREFIX: &str = "Plan was not approved";
const USER_FEEDBACK_MARKER: &str = "\n\nUser feedback: ";
const SUBMIT_PLAN: &str = "submit_plan";

/// `resultText`: the string result, or a string `content` on an object result, else empty.
fn result_text(result: &Value) -> &str {
    match result {
        Value::String(text) => text,
        Value::Object(_) => result
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        _ => "",
    }
}

/// `hasInlineFeedback`: a non-empty `submittedPlan.feedback`, or the feedback marker in the text.
fn has_inline_feedback(result: &Value) -> bool {
    let inline = result
        .get("submittedPlan")
        .and_then(|plan| plan.get("feedback"))
        .and_then(Value::as_str)
        .is_some_and(|feedback| !feedback.is_empty());
    inline || result_text(result).contains(USER_FEEDBACK_MARKER)
}

/// `isRejectionWithoutFeedback`.
fn is_rejection_without_feedback(result: &Value) -> bool {
    result_text(result).starts_with(PLAN_REJECTED_PREFIX) && !has_inline_feedback(result)
}

/// `isPlanRejection` over a `tool-invocation` payload.
fn is_plan_rejection(invocation: &Value) -> bool {
    invocation.get("state").and_then(Value::as_str) == Some("result")
        && invocation.get("toolName").and_then(Value::as_str) == Some(SUBMIT_PLAN)
        && is_rejection_without_feedback(invocation.get("result").unwrap_or(&Value::Null))
}

/// `isPlanRejectionResultPart` over a `tool_result` content part.
fn is_plan_rejection_result_part(part: &Value) -> bool {
    part.get("type").and_then(Value::as_str) == Some("tool_result")
        && part.get("name").and_then(Value::as_str) == Some(SUBMIT_PLAN)
        && is_rejection_without_feedback(part.get("result").unwrap_or(&Value::Null))
}

/// `processInputStep`: returns the abort reason, or `None` when the step proceeds.
///
/// `step_number` is `None` when the dist's `stepNumber` is `undefined`. Only the number `0`
/// skips the check, as the dist's `=== 0` does.
pub fn plan_rejection_abort(
    messages: &[Value],
    step_number: Option<&Value>,
) -> Option<&'static str> {
    if step_number.and_then(Value::as_f64) == Some(0.0) {
        return None;
    }
    let last_assistant = messages
        .iter()
        .rev()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))?;
    let content = last_assistant.get("content")?;
    let parts = match content {
        Value::Array(parts) => parts.as_slice(),
        _ => content
            .get("parts")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice),
    };
    let aborts = parts.iter().any(|part| {
        (part.get("type").and_then(Value::as_str) == Some("tool-invocation")
            && part.get("toolInvocation").is_some_and(is_plan_rejection))
            || is_plan_rejection_result_part(part)
    });
    if aborts {
        return Some(PLAN_REJECTED_ABORT);
    }
    let legacy_aborts = !content.is_array()
        && content
            .get("toolInvocations")
            .and_then(Value::as_array)
            .is_some_and(|invocations| invocations.iter().any(is_plan_rejection));
    legacy_aborts.then_some(PLAN_REJECTED_ABORT)
}
