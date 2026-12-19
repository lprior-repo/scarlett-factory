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
    if let Some(text) = native.filter(|text| is_analysis(text)) {
        return Ok(text);
    }
    inline_text(model_id, instructions, user, &schema).await
}

fn is_analysis(text: &str) -> bool {
    serde_json::from_str::<AnalyzeOutput>(text).is_ok()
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
