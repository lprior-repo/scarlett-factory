use scarlett_types::{FlowItem, PlanType};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

use super::{PlanningInputs, PlanningTargets};

pub const MAX_PLANNING_CAPACITY: u16 = 100;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanningCandidate {
    pub card_id: String,
    pub title: String,
    pub flow_item: FlowItem,
    pub plan_type: PlanType,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidatePlan {
    pub capacity: u16,
    #[serde(default)]
    pub inputs: Option<PlanningInputs>,
    pub candidates: Vec<PlanningCandidate>,
    #[serde(default)]
    pub reserved_improvement: u16,
}

fn customer_kind(kind: FlowItem) -> Option<usize> {
    match kind {
        FlowItem::Feature => Some(0),
        FlowItem::Defect => Some(1),
        FlowItem::Risk => Some(2),
        FlowItem::Debt => Some(3),
        FlowItem::Improvement | FlowItem::Triage => None,
    }
}

pub fn select_candidates(
    targets: PlanningTargets,
    capacity: u16,
    candidates: impl IntoIterator<Item = PlanningCandidate>,
) -> CandidatePlan {
    let capacity = capacity.min(MAX_PLANNING_CAPACITY);
    let mut queues: [[VecDeque<PlanningCandidate>; 4]; 2] = Default::default();
    for candidate in candidates {
        let Some(kind) = customer_kind(candidate.flow_item) else { continue };
        let group = match candidate.plan_type {
            PlanType::Planned => 0,
            PlanType::Unplanned => 1,
            PlanType::Canceled | PlanType::Aged => continue,
        };
        if let Some(queue) = queues.get_mut(group).and_then(|set| set.get_mut(kind))
            && queue.len() < usize::from(capacity)
        {
            queue.push_back(candidate);
        }
    }
    let [planned, unplanned] = queues.each_ref().map(|group| group.iter().map(VecDeque::len).sum::<usize>());
    let size = usize::from(capacity).min(planned + unplanned);
    let midpoint = usize::from(targets.planned_share_min_percent) + usize::from(targets.planned_share_max_percent);
    let desired = (size * midpoint + 100) / 200;
    let planned_slots = desired.clamp(size.saturating_sub(unplanned), size.min(planned));
    let weights = [targets.feature_percent, targets.defect_percent, targets.risk_percent, targets.debt_percent];
    let mut selected = Vec::with_capacity(size);
    let mut chosen = [0_i32; 4];
    for position in 0..size {
        let group = usize::from((position + 1) * planned_slots / size == position * planned_slots / size);
        let Some(queues) = queues.get_mut(group) else { break };
        if let Some(candidate) = next_candidate(queues, weights, &mut chosen, position + 1) {
            selected.push(candidate);
        }
    }
    CandidatePlan { capacity, inputs: None, candidates: selected, reserved_improvement: 0 }
}

fn next_candidate(
    queues: &mut [VecDeque<PlanningCandidate>; 4],
    weights: [u8; 4],
    chosen: &mut [i32; 4],
    position: usize,
) -> Option<PlanningCandidate> {
    let position = i32::try_from(position).ok()?;
    let index = queues.iter().zip(weights).zip(chosen.iter()).enumerate()
        .filter(|(_, ((queue, _), _))| !queue.is_empty())
        .max_by_key(|(index, ((_, weight), count))| {
            (position * i32::from(*weight) - **count * 100, std::cmp::Reverse(*index))
        })?.0;
    *chosen.get_mut(index)? += 1;
    queues.get_mut(index)?.pop_front()
}

#[cfg(test)]
mod tests;
