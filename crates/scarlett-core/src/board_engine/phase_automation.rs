use crate::board_engine::board::{Boards, RuleEvaluator, group_matches};
use chrono::DateTime;
use serde_json::{Map, Value};

pub const PHASE_EXIT_METADATA_KEY: &str = "phaseExit";

const DEFAULT_BOARD: &str = "work";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageEntry {
    pub stage: String,
    pub entered_at: String,
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkItem {
    pub board: Option<String>,
    pub stages: Vec<String>,
    pub stage_history: Vec<StageEntry>,
    pub metadata: Map<String, Value>,
}

impl WorkItem {
    fn board_key(&self) -> &str {
        self.board.as_deref().unwrap_or(DEFAULT_BOARD)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision<'a> {
    Transition { board: &'a str, stage: &'a str },
    InvokeSkill { role: &'a str },
}

pub fn exit_tool_succeeded(item: &WorkItem, stage: &str, tool_id: &str) -> bool {
    let Some(exit) = item
        .metadata
        .get(PHASE_EXIT_METADATA_KEY)
        .and_then(Value::as_object)
    else {
        return false;
    };
    let phase = exit.get("phase").and_then(Value::as_str);
    let tool = exit.get("tool").and_then(Value::as_str);
    let Some(at) = exit.get("at").and_then(Value::as_str) else {
        return false;
    };
    if phase != Some(stage) || tool != Some(tool_id) {
        return false;
    }
    let Some(entered) = item
        .stage_history
        .iter()
        .rev()
        .find(|entry| entry.stage == stage && entry.open)
    else {
        return false;
    };
    match (parse_instant(at), parse_instant(&entered.entered_at)) {
        (Some(at), Some(entered)) => at >= entered,
        _ => false,
    }
}

pub fn starts_in_auto_phase<R: RuleEvaluator>(
    boards: &Boards,
    item: &WorkItem,
    decision: Decision<'_>,
    facts: &Map<String, Value>,
    rules: &R,
) -> bool {
    match decision {
        Decision::Transition { board, stage } => boards
            .get(board)
            .is_some_and(|board| board.starts_automatically(stage, Some(facts), rules)),
        Decision::InvokeSkill { role } => {
            let [stage] = item.stages.as_slice() else {
                return false;
            };
            let Some(board) = boards.get(item.board_key()) else {
                return false;
            };
            board.role_for_phase(stage) == Some(role)
                && board.starts_automatically(stage, Some(facts), rules)
        }
    }
}

pub fn auto_approved_exit_tool<'b, R: RuleEvaluator>(
    boards: &'b Boards,
    item: &WorkItem,
    facts: &Map<String, Value>,
    rules: &R,
) -> Option<&'b str> {
    let [stage] = item.stages.as_slice() else {
        return None;
    };
    let phase = boards.get(item.board_key())?.phases().get(stage)?;
    if phase.get("kind").and_then(Value::as_str) != Some("working") {
        return None;
    }
    let exit = phase.get("exitTool")?;
    if !exit.get("autoApprove").is_some_and(js_truthy) {
        return None;
    }
    if !group_matches(exit.get("autoApproveWhen"), facts, rules) {
        return None;
    }
    exit.get("id").and_then(Value::as_str)
}

fn parse_instant(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|instant| instant.timestamp_millis())
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
