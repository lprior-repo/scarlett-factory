use scarlett_core::review_rubric::{MAX_REASON_BYTES, ReviewRubric};
use serde_json::{Map, Value, json};

pub(super) fn schema() -> Value {
    let properties: Map<String, Value> = ReviewRubric::QUESTIONS
        .into_iter()
        .map(|(key, question)| {
            (
                key.into(),
                json!({
                    "type": "object",
                    "description": question,
                    "properties": {
                        "yes": {"type": "boolean"},
                        "reason": {"type": "string", "minLength": 1, "maxLength": MAX_REASON_BYTES}
                    },
                    "required": ["yes", "reason"],
                    "additionalProperties": false
                }),
            )
        })
        .collect();
    json!({
        "type": "object",
        "description": "Answer every question yes or no with a one-line reason. Approving requires every answer to be yes.",
        "required": ReviewRubric::QUESTIONS.map(|(key, _)| key),
        "properties": properties,
        "additionalProperties": false
    })
}

#[cfg(test)]
pub(in crate::units) fn fixture(scope_matches: bool) -> Value {
    json!({
        "exact_scope": {"yes": scope_matches, "reason": "Compared the limit with the contract."},
        "tests_preserved": {"yes": true, "reason": "The diff adds assertions without removing coverage."},
        "minimal_change": {"yes": true, "reason": "Only the necessary transition changed."},
        "typed_errors": {"yes": true, "reason": "The invalid input returns a typed error."},
        "efficient_ownership": {"yes": true, "reason": "The request is borrowed throughout."},
        "unsafe_reviewed": {"yes": true, "reason": "The diff contains no unsafe blocks."},
        "public_docs": {"yes": true, "reason": "No public interfaces changed."},
        "ready_unchanged": {"yes": true, "reason": "The transition and error handling are readable."}
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verdict_refuses_incomplete_or_multiline_rubric() {
        let head = "1111111111111111111111111111111111111111";
        let tools = super::super::tests::review_tools(head);
        let mut args = json!({
            "verdict": "request changes", "findings": "The limit is too high.", "reviewedHeadSha": head,
            "acceptanceTests": {"weakened":"clear","skipped":"clear","specialCased":"clear"},
            "rubric": fixture(false)
        });
        args["rubric"]["exact_scope"]["reason"] = json!("One\nTwo");
        assert!(
            matches!(tools.record(&args).await, Err(error) if error.contains("one nonblank line"))
        );
        args["rubric"] = fixture(false);
        if let Some(fields) = args["rubric"].as_object_mut() {
            fields.remove("typed_errors");
        }
        assert!(
            matches!(tools.record(&args).await, Err(error) if error.contains("missing field `typed_errors`"))
        );
    }
}
