//! Pure durable goal-objective contract: the thread-state record, effective
//! settings precedence, judge prompt and verdict decoding. No I/O.
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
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
    #[serde(
        default,
        deserialize_with = "deserialize_field",
        skip_serializing_if = "Field::is_absent"
    )]
    pub active_duration_ms: Field<f64>,
    pub started_at: i64,
    pub updated_at: i64,
    #[serde(
        default,
        deserialize_with = "deserialize_field",
        skip_serializing_if = "Field::is_absent"
    )]
    pub max_runs: Field<u64>,
    #[serde(
        default,
        deserialize_with = "deserialize_field",
        skip_serializing_if = "Field::is_absent"
    )]
    pub judge_model_id: Field<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_field",
        skip_serializing_if = "Field::is_absent"
    )]
    pub prompt: Field<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_field",
        skip_serializing_if = "Field::is_absent"
    )]
    pub paused_reason: Field<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// A stored optional field that keeps an absent key apart from an explicit JSON
/// `null`, so a read-modify-write writes back what it read.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Field<T> {
    #[default]
    Absent,
    Null,
    Value(T),
}

impl<T> Field<T> {
    /// The stored value; `null` and absent both read as missing, like `??`.
    pub fn get(&self) -> Option<&T> {
        match self {
            Self::Value(value) => Some(value),
            Self::Absent | Self::Null => None,
        }
    }

    pub fn is_absent(&self) -> bool {
        matches!(self, Self::Absent)
    }
}

impl<T: Serialize> Serialize for Field<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::Absent | Self::Null => serializer.serialize_none(),
        }
    }
}

fn deserialize_field<'de, D, T>(deserializer: D) -> Result<Field<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(match Option::<T>::deserialize(deserializer)? {
        Some(value) => Field::Value(value),
        None => Field::Null,
    })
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

/// Decodes the stored `(threadId, "goal")` value. An absent row and stored JSON `null`
/// both mean the thread has no goal.
pub fn goal_record_from_state(
    value: Option<Value>,
) -> Result<Option<GoalRecord>, serde_json::Error> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value).map(Some),
    }
}

/// Record value if present, else agent config, else built-in default.
pub fn resolve_effective_settings(
    record: &GoalRecord,
    agent: &AgentGoalSettings,
) -> EffectiveGoalSettings {
    EffectiveGoalSettings {
        judge_model_id: record
            .judge_model_id
            .get()
            .cloned()
            .or_else(|| agent.judge_model_id.clone()),
        max_runs: record
            .max_runs
            .get()
            .copied()
            .or(agent.max_runs)
            .unwrap_or(DEFAULT_GOAL_MAX_RUNS),
        prompt: record
            .prompt
            .get()
            .cloned()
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

/// Truncate to the first 4000 UTF-16 units like the original `slice(0, 4000)`; a
/// surrogate pair split at the boundary keeps its lone high half.
pub fn truncate_for_judge(value: &str) -> Vec<u16> {
    let mut units: Vec<u16> = value
        .encode_utf16()
        .take(JUDGE_TEXT_LIMIT_UNITS + 1)
        .collect();
    if units.len() > JUDGE_TEXT_LIMIT_UNITS {
        units.truncate(JUDGE_TEXT_LIMIT_UNITS);
        units.extend(JUDGE_TEXT_TRUNCATION_MARKER.encode_utf16());
    }
    units
}

/// The judge's user message as UTF-16 units, byte-for-byte as the original `createPrompt` builds it.
pub fn build_judge_prompt(
    objective: &str,
    output: &str,
    latest_user: Option<(&str, usize)>,
) -> Vec<u16> {
    let mut prompt: Vec<u16> = format!("Goal: {objective}").encode_utf16().collect();
    if let Some((content, steps)) = latest_user.filter(|(content, _)| !content.is_empty()) {
        prompt.extend("\n\nLatest user message:\n".encode_utf16());
        prompt.extend(truncate_for_judge(content));
        prompt
            .extend(format!("\n\nAssistant steps since that user message: {steps}").encode_utf16());
    }
    prompt.extend(format!("\n\nLatest assistant message:\n{output}").encode_utf16());
    prompt
}

/// `JSON.stringify` of a UTF-16 string: lone surrogates become `\uXXXX` escapes so the
/// request body stays valid JSON, as the original's.
pub fn json_string_from_utf16(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok('"') => out.push_str("\\\""),
            Ok('\\') => out.push_str("\\\\"),
            Ok('\u{8}') => out.push_str("\\b"),
            Ok('\u{c}') => out.push_str("\\f"),
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c) if u32::from(c) < 0x20 => push_unicode_escape(&mut out, u32::from(c) as u16),
            Ok(c) => out.push(c),
            Err(error) => push_unicode_escape(&mut out, error.unpaired_surrogate()),
        }
    }
    out.push('"');
    out
}

fn push_unicode_escape(out: &mut String, unit: u16) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push_str("\\u");
    for shift in [12u32, 8, 4, 0] {
        out.push(char::from(HEX[usize::from((unit >> shift) & 0xf)]));
    }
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

    #[test]
    fn judge_prompt_omits_latest_user_section_for_empty_content() {
        let with_empty = build_judge_prompt("ship", "done", Some(("", 3)));
        let without = build_judge_prompt("ship", "done", None);
        assert_eq!(with_empty, without);
        assert_eq!(
            String::from_utf16_lossy(&without),
            "Goal: ship\n\nLatest assistant message:\ndone"
        );
    }

    #[test]
    fn goal_state_absent_or_null_is_no_goal() {
        assert_eq!(goal_record_from_state(None).ok(), Some(None));
        assert_eq!(goal_record_from_state(Some(Value::Null)).ok(), Some(None));
    }

    #[test]
    fn goal_state_round_trips_the_stored_record() {
        let stored = serde_json::to_value(record()).ok();
        assert_eq!(
            goal_record_from_state(stored).ok().flatten(),
            Some(record())
        );
    }

    #[test]
    fn goal_state_rejects_a_malformed_record() {
        assert!(goal_record_from_state(Some(Value::from(7))).is_err());
    }

    fn record() -> GoalRecord {
        GoalRecord {
            id: "g1".into(),
            objective: "ship".into(),
            status: GoalStatus::Active,
            runs_used: 0,
            active_duration_ms: Field::Absent,
            started_at: 1,
            updated_at: 1,
            max_runs: Field::Absent,
            judge_model_id: Field::Absent,
            prompt: Field::Absent,
            paused_reason: Field::Absent,
            extra: Map::new(),
        }
    }

    #[test]
    fn record_fields_override_agent_config() {
        let mut rec = record();
        rec.max_runs = Field::Value(7);
        rec.judge_model_id = Field::Value("m1".into());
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
        let expected: Vec<u16> = "a"
            .repeat(4000)
            .encode_utf16()
            .chain(JUDGE_TEXT_TRUNCATION_MARKER.encode_utf16())
            .collect();
        assert_eq!(truncate_for_judge(&long), expected);
        let exact = "a".repeat(4000);
        assert_eq!(
            truncate_for_judge(&exact),
            exact.encode_utf16().collect::<Vec<u16>>()
        );
    }

    #[test]
    fn truncation_keeps_split_surrogate_half() {
        let text = format!("{}\u{1F600}", "a".repeat(3999));
        let truncated = truncate_for_judge(&text);
        assert_eq!(truncated.len(), 4000 + JUDGE_TEXT_TRUNCATION_MARKER.len());
        assert_eq!(truncated.get(3999), Some(&0xD83D));
    }

    #[test]
    fn json_string_escapes_like_json_stringify() {
        let units: Vec<u16> = "a\"\\\n\u{1}".encode_utf16().chain([0xD83D]).collect();
        assert_eq!(
            json_string_from_utf16(&units),
            "\"a\\\"\\\\\\n\\u0001\\ud83d\""
        );
    }

    #[test]
    fn stored_null_survives_round_trip() -> Result<(), serde_json::Error> {
        let raw = r#"{"id":"g1","objective":"ship","status":"active","runsUsed":0,"startedAt":1,"updatedAt":1,"maxRuns":null,"pausedReason":null}"#;
        let rec: GoalRecord = serde_json::from_str(raw)?;
        assert_eq!(rec.max_runs, Field::Null);
        assert_eq!(rec.paused_reason, Field::Null);
        assert_eq!(rec.judge_model_id, Field::Absent);
        let value = serde_json::to_value(&rec)?;
        assert_eq!(value["maxRuns"], Value::Null);
        assert!(value.get("judgeModelId").is_none());
        Ok(())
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
