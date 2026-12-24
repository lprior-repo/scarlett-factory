use serde_json::{Value, json};

use crate::turn::FactoryError;
use crate::turn::complete_structured::structured_output_text;
use crate::turn::complete_text::complete_text;
use crate::turn::goal_step::GoalJudge;
use crate::turn::rig_boundary::{Speaker, Turn};
use scarlett_core::contracts::goal::AnalyzeOutput;

const DECISION_DESCRIPTION: &str = "Whether the goal is done, should continue autonomously, or is at an explicit user checkpoint required by the goal";
const REASON_DESCRIPTION: &str =
    "Brief explanation of what was accomplished or what remains to be done";

fn analyze_schema() -> Value {
    json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "type": "object",
        "properties": {
            "decision": {
                "type": "string",
                "enum": ["done", "continue", "waiting"],
                "description": DECISION_DESCRIPTION
            },
            "reason": {"type": "string", "description": REASON_DESCRIPTION}
        },
        "required": ["decision", "reason"]
    })
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ModelGoalJudge;

impl GoalJudge for ModelGoalJudge {
    async fn analyze(
        &self,
        model_id: &str,
        instructions: &str,
        prompt: &[u16],
    ) -> Result<String, FactoryError> {
        let user = String::from_utf16_lossy(prompt);
        judge_text(model_id, instructions, &user).await
    }
}

async fn judge_text(
    model_id: &str,
    instructions: &str,
    user: &str,
) -> Result<String, FactoryError> {
    let schema = analyze_schema();
    let native = structured_output_text(model_id, instructions, user, &schema)
        .await
        .map_err(|error| FactoryError::new(error.to_string()))?;
    if let Some(text) = native
        .map(|text| normalize_judge_text(&text))
        .filter(|text| is_analysis(text))
    {
        return Ok(text);
    }
    let text = inline_text(model_id, instructions, user, &schema).await?;
    let normalized = normalize_judge_text(&text);
    if is_analysis(&normalized) {
        return Ok(normalized);
    }
    Ok(text)
}

fn is_analysis(text: &str) -> bool {
    serde_json::from_str::<AnalyzeOutput>(text).is_ok()
}

/// Extract a JSON value from provider text using `rig_core::structured_output::json_in_text`
/// so `goal_step`'s strict `AnalyzeOutput` parse sees the judge object even when
/// providers wrap JSON in markdown fences or surrounding prose.
/// Returns the trimmed input unchanged when it is already valid JSON or contains
/// no parseable JSON value, preserving the fail-closed path downstream.
fn normalize_judge_text(text: &str) -> String {
    let trimmed = text.trim();
    if serde_json::from_str::<Value>(trimmed).is_ok() {
        return trimmed.to_owned();
    }
    rig_core::structured_output::json_in_text::<Value>(trimmed)
        .ok()
        .and_then(|value| serde_json::to_string(&value).ok())
        .unwrap_or_else(|| trimmed.to_owned())
}

async fn inline_text(
    model_id: &str,
    instructions: &str,
    user: &str,
    schema: &Value,
) -> Result<String, FactoryError> {
    let (provider, model) = model_id
        .split_once('/')
        .ok_or_else(|| FactoryError::new(format!("invalid model id {model_id}")))?;
    let instruction = format!(
        "Return your response as JSON matching this schema:\n\n{schema}\n\nReturn only valid JSON. Do not include markdown or explanatory text."
    );
    let system = [instructions];
    let parts = [user, instruction.as_str()];
    let turns = [
        Turn {
            speaker: Speaker::System,
            parts: &system,
        },
        Turn {
            speaker: Speaker::User,
            parts: &parts,
        },
    ];
    complete_text(provider, model, &turns).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use scarlett_core::contracts::goal::JudgeDecision;

    #[test]
    fn fenced_multiline_json_normalizes_to_parseable_analysis() {
        let fenced = "```json\n{\"decision\":\"done\",\"reason\":\"all good\"}\n```";
        let normalized = normalize_judge_text(fenced);
        let parsed: AnalyzeOutput =
            serde_json::from_str(&normalized).expect("normalized fenced JSON must parse");
        assert_eq!(parsed.decision, JudgeDecision::Done);
        assert_eq!(parsed.reason, "all good");
    }

    #[test]
    fn fenced_inline_single_line_json_normalizes() {
        let fenced = "```json {\"decision\":\"continue\",\"reason\":\"more work\"} ```";
        let normalized = normalize_judge_text(fenced);
        let parsed: AnalyzeOutput =
            serde_json::from_str(&normalized).expect("inline fenced JSON must parse");
        assert_eq!(parsed.decision, JudgeDecision::Continue);
    }

    #[test]
    fn clean_json_is_only_trimmed() {
        let clean = "  {\"decision\":\"waiting\",\"reason\":\"checkpoint\"}  ";
        let normalized = normalize_judge_text(clean);
        assert_eq!(
            normalized,
            "{\"decision\":\"waiting\",\"reason\":\"checkpoint\"}"
        );
        assert!(is_analysis(&normalized));
    }

    #[test]
    fn broken_json_passes_through_unchanged() {
        let broken = "{\"decision\":\"done\",\"reason\":\"truncated";
        assert_eq!(normalize_judge_text(broken), broken);
        assert!(!is_analysis(&normalize_judge_text(broken)));
    }

    #[test]
    fn fenced_but_invalid_decision_strips_fence_and_fails_parse() {
        let fenced_broken = "```json\n{\"decision\":\"maybe\",\"reason\":\"x\"}\n```";
        let normalized = normalize_judge_text(fenced_broken);
        assert_eq!(normalized, "{\"decision\":\"maybe\",\"reason\":\"x\"}");
        assert!(!is_analysis(&normalized));
    }

    #[test]
    fn prose_wrapped_json_normalizes_via_rig_core_json_in_text() {
        let wrapped =
            "Here is the verdict:\n```json\n{\"decision\":\"done\",\"reason\":\"shipped\"}\n```\nAll checks passed.";
        let normalized = normalize_judge_text(wrapped);
        let parsed: AnalyzeOutput =
            serde_json::from_str(&normalized).expect("prose-wrapped JSON must parse");
        assert_eq!(parsed.decision, JudgeDecision::Done);
        assert_eq!(parsed.reason, "shipped");
    }
}
