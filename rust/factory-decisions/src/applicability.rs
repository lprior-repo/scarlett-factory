//! Whether a skill run's card has moved on from the phase the run was decided for.

use chrono::{DateTime, Utc};

use crate::decision::{DecisionRecord, skill_decision_role};

/// One stage a card has been in (`stageHistory` entry).
#[derive(Clone, Debug, PartialEq)]
pub struct StageEntry {
    pub stage: String,
    pub entered_at: DateTime<Utc>,
    pub exited_at: Option<DateTime<Utc>>,
}

/// The work item fields the overtaken rule reads.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkItemView {
    pub id: String,
    pub board: String,
    pub stage_history: Vec<StageEntry>,
}

/// A sibling decision in the same evaluation; only transitions matter to the rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiblingDecision {
    pub evaluation_id: String,
    pub kind: String,
    pub stage: Option<String>,
}

/// Board definitions the rule consults. Built-in boards only; see `rust/MAP.md`.
pub trait BoardSemantics {
    /// Whether `board` is the built-in Work board (`codeBoardOf(board) === workBoard`).
    fn is_work_board(&self, board: &str) -> bool;
    /// The seat role of `stage` on `board` (`resolvePhaseSemantics(...)?.role`).
    fn role_for_phase(&self, board: &str, stage: &str) -> Option<String>;
}

/// `workStageCarries` from `boards/legacy-plan-role.js`. `None` when the board is not Work.
pub fn work_stage_carries(
    is_work: bool,
    phase_role: Option<&str>,
    stage: &str,
    role: &str,
    skill: Option<&str>,
) -> Option<bool> {
    if !is_work {
        return None;
    }
    if role == "plan" {
        return Some(stage == "planning");
    }
    if role != "work" {
        return Some(phase_role == Some(role));
    }
    if phase_role != Some("work") {
        return Some(false);
    }
    Some((stage == "planning") == (skill == Some("factory-plan")))
}

/// The decision a card is checked against: when it was made and which seat and skill it was for.
#[derive(Clone, Copy, Debug)]
pub struct Decided<'a> {
    pub created_at: DateTime<Utc>,
    pub evaluation_id: &'a str,
    pub role: &'a str,
    pub skill: Option<&'a str>,
}

fn carries_role(
    boards: &impl BoardSemantics,
    item: &WorkItemView,
    decided: Decided<'_>,
    stage: &str,
) -> bool {
    let phase = boards.role_for_phase(&item.board, stage);
    let is_work = boards.is_work_board(&item.board);
    work_stage_carries(
        is_work,
        phase.as_deref(),
        stage,
        decided.role,
        decided.skill,
    )
    .unwrap_or_else(|| phase.as_deref() == Some(decided.role))
}

/// Stages entered after the decision and not yet exited, narrowed to the ones that move the card
/// off the decided phase.
fn moved_on_entries<'a>(
    boards: &impl BoardSemantics,
    item: &'a WorkItemView,
    decided: Decided<'_>,
) -> Vec<&'a StageEntry> {
    let decided_at = decided.created_at;
    let entered_since: Vec<&StageEntry> = item
        .stage_history
        .iter()
        .filter(|entry| entry.exited_at.is_none() && entry.entered_at > decided_at)
        .collect();
    let decided_phase_carried = item.stage_history.iter().any(|entry| {
        entry.entered_at <= decided_at
            && entry.exited_at.is_none_or(|exit| exit > decided_at)
            && carries_role(boards, item, decided, &entry.stage)
    });
    if decided_phase_carried {
        return entered_since;
    }
    entered_since
        .into_iter()
        .filter(|entry| !carries_role(boards, item, decided, &entry.stage))
        .collect()
}

/// `decisionOvertaken`: the card has left the decided phase, unless a sibling transition covers it.
/// A missing work item counts as overtaken.
pub fn decision_overtaken(
    boards: &impl BoardSemantics,
    item: Option<&WorkItemView>,
    decided: Decided<'_>,
    siblings: &[SiblingDecision],
) -> bool {
    let Some(item) = item else {
        return true;
    };
    let moved_on = moved_on_entries(boards, item, decided);
    if moved_on.is_empty() {
        return false;
    }
    let covered_stages: Vec<&str> = siblings
        .iter()
        .filter(|sibling| sibling.evaluation_id == decided.evaluation_id)
        .filter(|sibling| sibling.kind == "transition")
        .filter_map(|sibling| sibling.stage.as_deref())
        .collect();
    moved_on
        .iter()
        .any(|entry| !covered_stages.contains(&entry.stage.as_str()))
}

/// `overtakenDecisionIds`: the ids of skill-run decisions whose card has moved on from their phase.
/// Only decisions that name a work item and a seat are candidates.
pub fn overtaken_decision_ids(
    boards: &impl BoardSemantics,
    items: &[WorkItemView],
    siblings: &[SiblingDecision],
    records: &[DecisionRecord],
) -> Vec<String> {
    records
        .iter()
        .filter_map(|record| {
            let work_item_id = record.work_item_id.as_deref()?;
            let role = skill_decision_role(&record.decision)?;
            let skill = record.decision.get("skillName").and_then(|v| v.as_str());
            let item = items.iter().find(|item| item.id == work_item_id);
            let decided = Decided {
                created_at: record.created_at,
                evaluation_id: &record.evaluation_id,
                role,
                skill,
            };
            decision_overtaken(boards, item, decided, siblings).then(|| record.id.clone())
        })
        .collect()
}
