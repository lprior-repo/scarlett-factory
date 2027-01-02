use crate::model::KeyResult;

pub(crate) fn key_result(result: &KeyResult) -> String {
    let mut label = match (result.target_percent, result.current_percent, &result.assessment) {
        (Some(target), Some(current), _) => format!("{}: {current}% / {target}%", result.id),
        (Some(target), None, _) => format!("{}: no value / {target}%", result.id),
        (None, Some(current), _) => format!("{}: {current}% / no target", result.id),
        (None, None, Some(assessment)) => {
            let verdict = if assessment.judgment == "meets_expectation" {
                "Meets expectation"
            } else {
                "Needs work"
            };
            format!("{}: {verdict} ({}, {})", result.id, assessment.assessor, assessment.assessed_at)
        }
        (None, None, None) => format!("{}: no owner judgment yet", result.id),
    };
    if let Some(parent) = &result.leads_to {
        label.push_str(" (leading indicator for ");
        label.push_str(parent);
        label.push(')');
    }
    label
}

pub(crate) fn detail(goal: &crate::model::Goal) -> String {
    use std::fmt::Write as _;
    let mut text = goal.key_results.iter().map(key_result).collect::<Vec<_>>().join("; ");
    if let Some(outcome) = &goal.business_outcome {
        let status = |value: &str| match value {
            "meets_expectation" => "Meets expectation",
            "needs_work" => "Needs work",
            _ => "Not measured",
        };
        if !text.is_empty() { text.push_str(" · "); }
        let _ = write!(text, "Customer: {}; Employee: {}; Business: {}", status(&outcome.customer), status(&outcome.employee), status(&outcome.business));
    }
    if let Some(quality) = &goal.rust_quality {
        if !text.is_empty() {
            text.push_str(" · ");
        }
        let _ = write!(text, "Rust quality ({}): ", quality.domain);
        for (index, result) in quality.key_results.iter().enumerate() {
            if index != 0 {
                text.push_str("; ");
            }
            let _ = write!(text, "{}: {}", result.metric, result.target);
        }
    }
    if text.is_empty() { "No key results".to_owned() } else { text }
}

#[cfg(test)]
mod tests {
    use super::key_result;

    #[test]
    fn decoded_business_outcome_is_visible_in_goal_details() {
        let goals = crate::model::decode_goals(br#"{"goals":[{"id":"g","title":"Ship","keyResults":[],"businessOutcome":{"customer":"meets_expectation","employee":"needs_work","business":"needs_work"}}]}"#).unwrap();
        assert_eq!(super::detail(&goals[0]), "Customer: Meets expectation; Employee: Needs work; Business: Needs work");
    }
    #[test]
    fn decoded_quality_targets_are_visible_in_goal_details() {
        let goals = crate::model::decode_goals(br#"{"goals":[{"id":"g1","title":"Ship","keyResults":[],"rustQuality":{"domain":"platform","keyResults":[{"metric":"Public Rust API","target":"Zero unplanned breaking changes"}]}}]}"#).unwrap();
        assert_eq!(super::detail(&goals[0]), "Rust quality (platform): Public Rust API: Zero unplanned breaking changes");
    }
    use crate::model::{GoalAssessment, KeyResult};

    #[test]
    fn measured_result_without_target_shows_value() {
        let mut result = KeyResult {
            id: "quality".into(),
            current_percent: Some(42.5),
            leads_to: Some("outcome".into()),
            ..KeyResult::default()
        };
        assert_eq!(key_result(&result), "quality: 42.5% / no target (leading indicator for outcome)");
        result.assessment = Some(GoalAssessment {
            judgment: "meets_expectation".into(),
            assessor: "owner".into(),
            assessed_at: "today".into(),
        });
        assert_eq!(key_result(&result), "quality: 42.5% / no target (leading indicator for outcome)");
        result.target_percent = Some(80.0);
        assert_eq!(key_result(&result), "quality: 42.5% / 80% (leading indicator for outcome)");
        result.current_percent = None;
        result.target_percent = None;
        assert_eq!(key_result(&result), "quality: Meets expectation (owner, today) (leading indicator for outcome)");
    }
}
