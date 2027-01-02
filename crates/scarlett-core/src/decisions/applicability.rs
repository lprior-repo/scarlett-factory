use chrono::{DateTime, Utc};

use crate::decisions::decision::{DecisionRecord, skill_decision_role};

#[derive(Clone, Debug, PartialEq)]
pub struct StageEntry {
    pub stage: String,
    pub entered_at: DateTime<Utc>,
    pub exited_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkItemView {
    pub id: String,
    pub board: String,
    pub stage_history: Vec<StageEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiblingDecision {
    pub evaluation_id: String,
    pub kind: String,
    pub stage: Option<String>,
}

pub trait BoardSemantics {
    fn is_work_board(&self, board: &str) -> bool;
    fn role_for_phase(&self, board: &str, stage: &str) -> Option<String>;
}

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
    match work_stage_carries(
        is_work,
        phase.as_deref(),
        stage,
        decided.role,
        decided.skill,
    ) {
        Some(carries) => carries,
        None => phase.as_deref() == Some(decided.role),
    }
}

pub fn decision_overtaken(
    boards: &impl BoardSemantics,
    item: Option<&WorkItemView>,
    decided: Decided<'_>,
    siblings: &[SiblingDecision],
) -> bool {
    let Some(item) = item else {
        return true;
    };
    let decided_at = decided.created_at;
    let decided_phase_carried = item.stage_history.iter().any(|entry| {
        entry.entered_at <= decided_at
            && entry.exited_at.is_none_or(|exit| exit > decided_at)
            && carries_role(boards, item, decided, &entry.stage)
    });
    item.stage_history
        .iter()
        .filter(|entry| entry.exited_at.is_none() && entry.entered_at > decided_at)
        .filter(|entry| decided_phase_carried || !carries_role(boards, item, decided, &entry.stage))
        .any(|entry| {
            !siblings.iter().any(|sibling| {
                sibling.evaluation_id == decided.evaluation_id
                    && sibling.kind == "transition"
                    && sibling.stage.as_deref() == Some(entry.stage.as_str())
            })
        })
}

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
