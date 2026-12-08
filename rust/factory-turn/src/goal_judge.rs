//! The model-backed goal judge: mastra's `createGoalScorer` judge call. It asks for the
//! `analyzeOutputSchema` object natively first; when the reply is not that object, it asks
//! again with the schema injected inline into the user message (the scorer's
//! `fallbackJsonPromptInjection: 'inline'`).

use serde_json::{Value, json};

use crate::FactoryError;
use crate::complete_structured::structured_output_text;
use crate::complete_text::complete_text;
use crate::goal_step::GoalJudge;
use crate::rig_boundary::{Speaker, Turn};
use mastra_contracts::goal::AnalyzeOutput;

const DECISION_DESCRIPTION: &str = "Whether the goal is done, should continue autonomously, or is at an explicit user checkpoint required by the goal";
const REASON_DESCRIPTION: &str =
    "Brief explanation of what was accomplished or what remains to be done";

/// The judge's JSON Schema: `z.toJSONSchema(analyzeOutputSchema, { io: 'input', target: 'draft-07' })`.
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

/// Runs the judge over the model's own wire. `Send` futures only; no state is kept.
#[derive(Clone, Copy, Debug, Default)]
pub struct ModelGoalJudge;

impl GoalJudge for ModelGoalJudge {
    async fn analyze(
        &self,
        model_id: &str,
        instructions: &str,
        prompt: &[u16],
    ) -> Result<String, FactoryError> {
        // Lone surrogates cannot be carried in a UTF-8 request body; they become U+FFFD.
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

/// True when `text` parses as the judge's analysis object.
fn is_analysis(text: &str) -> bool {
    serde_json::from_str::<AnalyzeOutput>(text).is_ok()
}

/// The inline retry: the schema instruction is a second text part of the last user turn.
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
