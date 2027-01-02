use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ProgressKind {
    Prompt,
    PromptCompleted,
    FallbackPlan,
    Tools,
    BranchStarted,
    #[serde(other)]
    Other,
}

pub(super) fn kind(value: &Value) -> &'static str {
    match ProgressKind::deserialize(value) {
        Ok(ProgressKind::Prompt) => "Prompt",
        Ok(ProgressKind::PromptCompleted) => "PromptCompleted",
        Ok(ProgressKind::FallbackPlan) => "FallbackPlan",
        Ok(ProgressKind::Tools) => "Tools",
        Ok(ProgressKind::BranchStarted) => "BranchStarted",
        Ok(ProgressKind::Other) | Err(_) => "Other",
    }
}

#[cfg(test)]
mod tests {
    use scarlett_flow::{Event, ids::FiringId};
    use serde_json::json;

    #[test]
    fn progress_events_expose_typed_kinds_in_reports() {
        for (input, expected) in [
            ("prompt", "Prompt"),
            ("prompt_completed", "PromptCompleted"),
            ("fallback_plan", "FallbackPlan"),
            ("tools", "Tools"),
            ("branch_started", "BranchStarted"),
            ("branch_completed", "Other"),
        ] {
            let event = Event::Progress {
                firing: FiringId::new(3),
                attempt: 1,
                value: json!({"kind": input}),
            };
            let report = super::super::event_summary(&event, 4);
            assert_eq!(report["kind"], "progress");
            assert_eq!(report["progress_kind"], expected);
        }
    }
}
