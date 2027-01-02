use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::model::{
    FleetError, FleetPolicy, FleetSnapshot, IntakeState, ModelTier, OwnerId, RepairAction, RepoId,
    ResourceCharge, Role, WorkId, WorkItem, WorkState,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Allocation {
    pub work_id: WorkId,
    pub owner_id: OwnerId,
    pub repo_id: RepoId,
    pub role: Role,
    pub model_tier: ModelTier,
    pub resources: ResourceCharge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockReason {
    IntakeFrozen,
    NotReady,
    DuplicateOwner,
    DuplicateWork,
    Capacity,
    ResourceBudget,
    SolLowRatio,
    UnsupportedModel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionResult {
    Selected,
    Blocked(BlockReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkDecision {
    pub work_id: WorkId,
    pub result: DecisionResult,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetPlan {
    pub selected: Vec<Allocation>,
    pub decisions: Vec<WorkDecision>,
    pub available_slots: u16,
    pub repairs: Vec<RepairAction>,
    pub next_repo_cursor: Option<RepoId>,
    pub next_role_cursor: Option<Role>,
}

impl FleetPlan {
    pub fn build(snapshot: &FleetSnapshot, policy: &FleetPolicy) -> Result<Self, FleetError> {
        validate_policy(*policy)?;
        let mut accounting = Accounting::from_snapshot(snapshot, *policy)?;
        let duplicates = duplicated_work_ids(&snapshot.backlog);
        let mut ordered = ready_items(snapshot);
        fair_order(
            &mut ordered,
            snapshot.repo_cursor.as_ref(),
            snapshot.role_cursor.as_ref(),
        );
        if let Some(newest) = ordered.iter().map(|item| item.created_at.as_millis()).max()
            && newest >= 30_000
        {
            ordered.sort_by_key(|item| {
                let age = newest.saturating_sub(item.created_at.as_millis());
                (age < 30_000, if age >= 30_000 { item.created_at.as_millis() } else { 0 })
            });
        }
        let mut selected = Vec::new();
        let mut decisions = snapshot
            .backlog
            .iter()
            .filter(|work| work.state != WorkState::Ready)
            .map(|work| WorkDecision {
                work_id: work.work_id.clone(),
                result: DecisionResult::Blocked(BlockReason::NotReady),
            })
            .collect::<Vec<_>>();
        for work in ordered {
            let result = if duplicates.contains(&work.work_id) {
                DecisionResult::Blocked(BlockReason::DuplicateWork)
            } else {
                select_work(work, &mut accounting, *policy, &mut selected)?
            };
            decisions.push(WorkDecision {
                work_id: work.work_id.clone(),
                result,
            });
        }
        let next_repo_cursor = selected
            .last()
            .map(|allocation| allocation.repo_id.clone())
            .or_else(|| snapshot.repo_cursor.clone());
        let next_role_cursor = selected
            .last()
            .map(|allocation| allocation.role.clone())
            .or_else(|| snapshot.role_cursor.clone());
        let repairs = match &snapshot.intake {
            IntakeState::Open => Vec::new(),
            IntakeState::Frozen { repairs, .. } => repairs.clone(),
        };
        Ok(Self {
            selected,
            decisions,
            available_slots: accounting.available_slots,
            repairs,
            next_repo_cursor,
            next_role_cursor,
        })
    }
}

fn validate_policy(policy: FleetPolicy) -> Result<(), FleetError> {
    if !(1..=400).contains(&policy.global_cap) {
        return Err(FleetError::InvalidGlobalCap(policy.global_cap));
    }
    if policy.sol_low_auto_ratio != 20 && policy.sol_low_auto_ratio < 99 {
        return Err(FleetError::InvalidAutoRatio(policy.sol_low_auto_ratio));
    }
    Ok(())
}

struct Accounting {
    available_slots: u16,
    resources: ResourceCharge,
    running_auto_count: u32,
    running_sol_low_count: u32,
    reserved_sol_low_count: u32,
    owners: BTreeSet<OwnerId>,
    work_ids: BTreeSet<WorkId>,
    intake_frozen: bool,
}

impl Accounting {
    fn from_snapshot(snapshot: &FleetSnapshot, policy: FleetPolicy) -> Result<Self, FleetError> {
        if snapshot.reserved_slots > 0 {
            return Err(FleetError::UnclassifiedReservations(
                snapshot.reserved_slots,
            ));
        }
        let mut used_slots = 0u32;
        let mut resources = ResourceCharge::ZERO;
        let mut running_auto_count = 0u32;
        let mut running_sol_low_count = 0u32;
        let mut reserved_sol_low_count = 0u32;
        let mut owners = BTreeSet::new();
        for worker in &snapshot.running {
            used_slots = used_slots
                .checked_add(1)
                .ok_or(FleetError::AccountingOverflow)?;
            resources = add_resources(resources, worker.resources)?;
            match worker.model_tier {
                ModelTier::Auto => running_auto_count += 1,
                ModelTier::SolLow => running_sol_low_count += 1,
                ModelTier::LocalGpu | ModelTier::Mid | ModelTier::Smart => {}
            }
            if !owners.insert(worker.owner_id.clone()) {
                return Err(FleetError::DuplicateOwner);
            }
        }
        let mut reservation_owners = BTreeSet::new();
        for reservation in &snapshot.reservations {
            used_slots = used_slots
                .checked_add(u32::from(reservation.reserved_slots))
                .ok_or(FleetError::AccountingOverflow)?;
            let reservation_resources = reservation
                .resources
                .checked_mul(reservation.reserved_slots)
                .ok_or(FleetError::AccountingOverflow)?;
            resources = add_resources(resources, reservation_resources)?;
            if reservation.model_tier == ModelTier::SolLow {
                reserved_sol_low_count = reserved_sol_low_count
                    .checked_add(u32::from(reservation.reserved_slots))
                    .ok_or(FleetError::AccountingOverflow)?;
            }
            if reservation.reserved_slots > 0
                && (!reservation_owners.insert(reservation.owner_id.clone())
                    || owners.contains(&reservation.owner_id))
            {
                return Err(FleetError::DuplicateOwner);
            }
            if reservation.reserved_slots > 0 {
                owners.insert(reservation.owner_id.clone());
            }
        }
        if used_slots > u32::from(policy.global_cap) {
            return Err(FleetError::OverCapacity {
                used: used_slots,
                cap: policy.global_cap,
            });
        }
        if !policy.budgets.contains(resources) {
            return Err(FleetError::ExistingResourceOverBudget);
        }
        Ok(Self {
            available_slots: policy.remaining_capacity(used_slots)?,
            resources,
            running_auto_count,
            running_sol_low_count,
            reserved_sol_low_count,
            owners,
            work_ids: BTreeSet::new(),
            intake_frozen: matches!(snapshot.intake, IntakeState::Frozen { .. }),
        })
    }
}

fn add_resources(
    left: ResourceCharge,
    right: ResourceCharge,
) -> Result<ResourceCharge, FleetError> {
    left.checked_add(right)
        .ok_or(FleetError::AccountingOverflow)
}

fn duplicated_work_ids(items: &[WorkItem]) -> BTreeSet<WorkId> {
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    for item in items {
        if !seen.insert(item.work_id.clone()) {
            duplicates.insert(item.work_id.clone());
        }
    }
    duplicates
}

fn ready_items(snapshot: &FleetSnapshot) -> Vec<&WorkItem> {
    snapshot
        .backlog
        .iter()
        .filter(|work| work.state == WorkState::Ready)
        .collect()
}

fn fair_order(
    items: &mut Vec<&WorkItem>,
    repo_cursor: Option<&RepoId>,
    role_cursor: Option<&Role>,
) {
    items.sort_by(|left, right| {
        left.role
            .cmp(&right.role)
            .then_with(|| left.repo_id.cmp(&right.repo_id))
            .then_with(|| left.created_at.cmp(&right.created_at))
            .then_with(|| left.work_id.cmp(&right.work_id))
    });
    if let Some(last_role) = role_cursor {
        let rotation = match items.iter().position(|work| &work.role > last_role) {
            Some(rotation) => rotation,
            None => 0,
        };
        items.rotate_left(rotation);
    }
    let group_cap = items.len();
    let mut group_start = 0;
    for _ in 0..group_cap {
        if group_start >= items.len() {
            break;
        }
        let group_end = role_group_end(items, group_start);
        let Some(group) = items.get(group_start..group_end) else {
            break;
        };
        let reordered = interleave_repos(group, repo_cursor);
        items.splice(group_start..group_end, reordered);
        group_start = group_end;
    }
}

fn role_group_end(items: &[&WorkItem], group_start: usize) -> usize {
    let Some(first) = items.get(group_start) else {
        return group_start;
    };
    let Some(rest) = items.get(group_start..) else {
        return items.len();
    };
    match rest.iter().position(|work| work.role != first.role) {
        Some(offset) => group_start + offset,
        None => items.len(),
    }
}

fn interleave_repos<'a>(group: &[&'a WorkItem], repo_cursor: Option<&RepoId>) -> Vec<&'a WorkItem> {
    let mut queues: BTreeMap<RepoId, VecDeque<&WorkItem>> = BTreeMap::new();
    for item in group {
        queues
            .entry(item.repo_id.clone())
            .or_default()
            .push_back(*item);
    }
    let mut ordered_queues = queues.into_iter().collect::<Vec<_>>();
    if let Some(last_repo) = repo_cursor {
        let rotation = match ordered_queues.iter().position(|(repo, _)| repo > last_repo) {
            Some(rotation) => rotation,
            None => 0,
        };
        ordered_queues.rotate_left(rotation);
    }
    let mut reordered = Vec::with_capacity(group.len());
    for _ in 0..group.len() {
        let mut found = false;
        for (_, queue) in &mut ordered_queues {
            if let Some(item) = queue.pop_front() {
                reordered.push(item);
                found = true;
            }
        }
        if !found {
            break;
        }
    }
    reordered
}

fn select_work(
    work: &WorkItem,
    accounting: &mut Accounting,
    policy: FleetPolicy,
    selected: &mut Vec<Allocation>,
) -> Result<DecisionResult, FleetError> {
    if accounting.intake_frozen {
        return Ok(DecisionResult::Blocked(BlockReason::IntakeFrozen));
    }
    if accounting.work_ids.contains(&work.work_id) {
        return Ok(DecisionResult::Blocked(BlockReason::DuplicateWork));
    }
    if accounting.owners.contains(&work.owner_id) {
        return Ok(DecisionResult::Blocked(BlockReason::DuplicateOwner));
    }
    if accounting.available_slots == 0 {
        return Ok(DecisionResult::Blocked(BlockReason::Capacity));
    }
    let resources = match accounting.resources.checked_add(work.requested_resources) {
        Some(resources) if policy.budgets.contains(resources) => resources,
        _ => return Ok(DecisionResult::Blocked(BlockReason::ResourceBudget)),
    };
    if work.model_tier == ModelTier::SolLow
        && !policy.allows_sol_low_with_reservations(
            accounting.running_auto_count,
            accounting.running_sol_low_count,
            accounting.reserved_sol_low_count,
        )
    {
        return Ok(DecisionResult::Blocked(BlockReason::SolLowRatio));
    }
    accounting.available_slots -= 1;
    accounting.resources = resources;
    if work.model_tier == ModelTier::SolLow {
        accounting.reserved_sol_low_count += 1;
    }
    accounting.owners.insert(work.owner_id.clone());
    accounting.work_ids.insert(work.work_id.clone());
    selected.push(Allocation {
        work_id: work.work_id.clone(),
        owner_id: work.owner_id.clone(),
        repo_id: work.repo_id.clone(),
        role: work.role.clone(),
        model_tier: work.model_tier,
        resources: work.requested_resources,
    });
    Ok(DecisionResult::Selected)
}
