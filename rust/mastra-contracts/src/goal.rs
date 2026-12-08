//! Pure durable goal-objective contract: the thread-state record, effective
//! settings precedence, judge prompt and verdict decoding. No I/O.
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::sync::LazyLock;

pub const GOAL_STATE_TYPE: &str = "goal";
pub const GOAL_STATE_ID: &str = "goal";
pub const GOAL_SCORER_ID: &str = "goal-scorer";
/// Score the built-in judge emits for an explicit user checkpoint.
pub const GOAL_SCORE_WAITING: f64 = 0.5;
pub const DEFAULT_GOAL_MAX_RUNS: u64 = 50;
pub const DEFAULT_GOAL_JUDGE_PROMPT: &str = include_str!("goal_judge_prompt.txt");
const JUDGE_TEXT_LIMIT_UNITS: usize = 4000;
const JUDGE_TEXT_TRUNCATION_MARKER: &str = "\n...[truncated]";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoalStatus {
    Active,
    Paused,
    Done,
}

/// The durable objective stored per thread under `(threadId, "goal")`.
/// Unknown keys are preserved so a read-modify-write keeps them, as the
/// original spreads the existing record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoalRecord {
    pub id: String,
    pub objective: String,
    pub status: GoalStatus,
    pub runs_used: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_duration_ms: Option<f64>,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_reason: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Agent-level `goal` config: the fallbacks a record's own fields override.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentGoalSettings {
    pub judge_model_id: Option<String>,
    pub max_runs: Option<u64>,
    pub prompt: Option<String>,
    pub max_steps: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveGoalSettings {
    pub judge_model_id: Option<String>,
    pub max_runs: u64,
    pub prompt: String,
    pub max_steps: Option<u64>,
}

/// Record value if present, else agent config, else built-in default.
pub fn resolve_effective_settings(
    record: &GoalRecord,
    agent: &AgentGoalSettings,
) -> EffectiveGoalSettings {
    EffectiveGoalSettings {
        judge_model_id: record
            .judge_model_id
            .clone()
            .or_else(|| agent.judge_model_id.clone()),
        max_runs: record
            .max_runs
            .or(agent.max_runs)
            .unwrap_or(DEFAULT_GOAL_MAX_RUNS),
        prompt: record
            .prompt
            .clone()
            .or_else(|| agent.prompt.clone())
            .unwrap_or_else(|| DEFAULT_GOAL_JUDGE_PROMPT.to_owned()),
        max_steps: agent.max_steps,
    }
}

pub fn budget_paused_reason(max_runs: u64) -> String {
    format!(
        "Ran out of evaluation budget ({max_runs} runs) before reaching the goal \u{2014} raise maxRuns to resume."
    )
}

/// The judge's structured `analyze` output, decoded with serde (unknown keys ignored like zod).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JudgeDecision {
    Done,
    Continue,
    Waiting,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AnalyzeOutput {
    pub decision: JudgeDecision,
    pub reason: String,
}

/// Score the built-in judge assigns to a decision; a missing decision scores 0.
pub fn decision_score(decision: Option<JudgeDecision>) -> f64 {
    match decision {
        Some(JudgeDecision::Done) => 1.0,
        Some(JudgeDecision::Waiting) => GOAL_SCORE_WAITING,
        Some(JudgeDecision::Continue) | None => 0.0,
    }
}

/// Whether a scorer result means the judge itself failed to evaluate.
/// Only the default scorer's `0.5` is the explicit waiting checkpoint.
pub fn is_waiting_score(scorer_id: &str, score: f64) -> bool {
    scorer_id == GOAL_SCORER_ID && score == GOAL_SCORE_WAITING
}

pub fn is_working_memory_tool(name: &str) -> bool {
    matches!(
        name,
        "updateWorkingMemory" | "setWorkingMemory" | "update-working-memory"
    )
}

/// Truncate by UTF-16 code units like the original; a split surrogate pair is dropped.
pub fn truncate_for_judge(value: &str) -> Cow<'_, str> {
    if value.encode_utf16().count() <= JUDGE_TEXT_LIMIT_UNITS {
        return Cow::Borrowed(value);
    }
    let mut units = 0usize;
    let mut end = 0usize;
    for (index, character) in value.char_indices() {
        let width = character.len_utf16();
        if units + width > JUDGE_TEXT_LIMIT_UNITS {
            break;
        }
        units += width;
        end = index + character.len_utf8();
    }
    Cow::Owned(format!("{}{JUDGE_TEXT_TRUNCATION_MARKER}", &value[..end]))
}

/// The judge's user message, byte-for-byte as the original `createPrompt` builds it.
pub fn build_judge_prompt(
    objective: &str,
    output: &str,
    latest_user: Option<(&str, usize)>,
) -> String {
    let mut prompt = format!("Goal: {objective}");
    if let Some((content, steps)) = latest_user {
        prompt.push_str(&format!(
            "\n\nLatest user message:\n{}\n\nAssistant steps since that user message: {steps}",
            truncate_for_judge(content)
        ));
    }
    prompt.push_str(&format!("\n\nLatest assistant message:\n{output}"));
    prompt
}

static PARTIAL_REASON: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#""reason"\s*:\s*"((?:\\.|[^"\\])*)"#).ok());

/// The reason text decoded so far from a streaming, still-incomplete JSON verdict.
pub fn partial_reason(text: &str) -> Option<String> {
    let regex = PARTIAL_REASON.as_ref()?;
    let raw = regex.captures(text)?.get(1)?.as_str();
    let decoded = raw
        .replace("\\n", "\n")
        .replace("\\\"", "\"")
        .replace("\\\\", "\\");
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> GoalRecord {
        GoalRecord {
            id: "g1".into(),
            objective: "ship".into(),
            status: GoalStatus::Active,
            runs_used: 0,
            active_duration_ms: None,
            started_at: 1,
            updated_at: 1,
            max_runs: None,
            judge_model_id: None,
            prompt: None,
            paused_reason: None,
            extra: Map::new(),
        }
    }

    #[test]
    fn record_fields_override_agent_config() {
        let mut rec = record();
        rec.max_runs = Some(7);
        rec.judge_model_id = Some("m1".into());
        let agent = AgentGoalSettings {
            max_runs: Some(3),
            judge_model_id: Some("m2".into()),
            max_steps: Some(4),
            ..Default::default()
        };
        let effective = resolve_effective_settings(&rec, &agent);
        assert_eq!(effective.max_runs, 7);
        assert_eq!(effective.judge_model_id.as_deref(), Some("m1"));
        assert_eq!(effective.max_steps, Some(4));
    }

    #[test]
    fn defaults_apply_when_nothing_is_configured() {
        let effective = resolve_effective_settings(&record(), &AgentGoalSettings::default());
        assert_eq!(effective.max_runs, DEFAULT_GOAL_MAX_RUNS);
        assert_eq!(effective.prompt, DEFAULT_GOAL_JUDGE_PROMPT);
        assert_eq!(effective.judge_model_id, None);
    }

    #[test]
    fn decision_scores_match_judge() {
        assert_eq!(decision_score(Some(JudgeDecision::Done)), 1.0);
        assert_eq!(decision_score(Some(JudgeDecision::Waiting)), 0.5);
        assert_eq!(decision_score(Some(JudgeDecision::Continue)), 0.0);
        assert_eq!(decision_score(None), 0.0);
    }

    #[test]
    fn analyze_output_rejects_unknown_decision() -> Result<(), serde_json::Error> {
        assert!(
            serde_json::from_str::<AnalyzeOutput>(r#"{"decision":"maybe","reason":"x"}"#).is_err()
        );
        let ok: AnalyzeOutput =
            serde_json::from_str(r#"{"decision":"waiting","reason":"x","extra":1}"#)?;
        assert_eq!(ok.decision, JudgeDecision::Waiting);
        Ok(())
    }

    #[test]
    fn truncation_counts_utf16_units() {
        let long = "a".repeat(4001);
        assert_eq!(
            truncate_for_judge(&long),
            format!("{}{JUDGE_TEXT_TRUNCATION_MARKER}", "a".repeat(4000))
        );
        let exact = "a".repeat(4000);
        assert_eq!(truncate_for_judge(&exact), exact);
    }

    #[test]
    fn partial_reason_decodes_escapes() {
        let text = r#"{"decision":"continue","reason":"line one\nsay \"hi\""#;
        assert_eq!(
            partial_reason(text).as_deref(),
            Some("line one\nsay \"hi\"")
        );
        assert_eq!(partial_reason(r#"{"reason":"   "#), None);
    }
}
