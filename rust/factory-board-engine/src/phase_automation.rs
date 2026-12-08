//! Phase automation decisions (`boards/phase-automation.js`): whether a decision starts an
//! automatic phase, which exit tool a card may auto-approve, and whether an exit tool finished
//! since the card entered its phase.

use crate::board::{Boards, RuleEvaluator, group_matches};
use chrono::DateTime;
use serde_json::{Map, Value};

/// Card metadata key recording the last phase an exit tool finished (`phaseExit`).
pub const PHASE_EXIT_METADATA_KEY: &str = "phaseExit";

/// The board a work item without a `board` belongs to.
const DEFAULT_BOARD: &str = "work";

/// One visit of a card to a phase. `open` is true while the card has not left it; the source
/// records that as the absence of `exitedAt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageEntry {
    pub stage: String,
    pub entered_at: String,
    pub open: bool,
}

/// The work item fields phase automation reads.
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

/// A decision the board engine has made for a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision<'a> {
    Transition { board: &'a str, stage: &'a str },
    InvokeSkill { role: &'a str },
}

/// Whether the exit tool `tool_id` of `stage` finished since the card last entered that stage
/// (`exitToolSucceeded`). The `phaseExit` stamp must name the stage and tool and carry an `at`
/// no earlier than the open visit's entry. Unparseable instants never count.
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

/// Whether `decision` starts the run of a phase that starts on its own for this card, so it
/// needs nobody's approval (`startsInAutoPhase`).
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

/// The exit tool of the card's phase when it is approved without a person for this card
/// (`autoApprovedExitTool`). A working phase whose exit tool has `autoApprove` truthy approves
/// when its `autoApproveWhen` group matches (an absent group always matches).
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

/// `Date.parse` for the instants the factory writes (RFC 3339). Other formats JavaScript
/// accepts are not ported and read as unparseable.
fn parse_instant(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|instant| instant.timestamp_millis())
}

/// JavaScript truthiness of a JSON value.
fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}
