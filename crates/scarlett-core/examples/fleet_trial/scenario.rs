use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, IntakeState, ModelTier,
    OwnerId, RepairAction, RepoId, ReservationRecord, ResourceBudget, ResourceCharge, Role,
    Timestamp, WorkId, WorkItem, WorkState, WorkerRecord,
};

use super::{Summary, oracle};

const ACTIVE_CAP: u16 = 400;
const OPERATIONS_PER_SEED: u32 = 8;

pub fn check_ratio_boundaries(seed: u64, summary: &mut Summary) -> Result<(), String> {
    for (ratio, counts) in [(20u16, [19u32, 20, 21]), (99u16, [98u32, 99, 100])] {
        for autos in counts {
            let policy = policy(ACTIVE_CAP, ratio, ResourceBudget::UNLIMITED)?;
            let mut snapshot = FleetSnapshot::new();
            for index in 0..autos {
                snapshot.running.push(worker(
                    &format!("boundary-auto-{ratio}-{index}"),
                    &format!("boundary-owner-{ratio}-{index}"),
                    ModelTier::Auto,
                    ResourceCharge::ZERO,
                ));
            }
            snapshot.backlog.push(item(
                "boundary-sol",
                "boundary-sol-owner",
                "sol-repo",
                ModelTier::SolLow,
                ResourceCharge::ZERO,
                WorkState::Ready,
                0,
            ));
            let plan = FleetPlan::build(&snapshot, &policy)
                .map_err(|error| format!("seed={seed} ratio boundary: {error}"))?;
            oracle::check(&snapshot, &policy, &plan.selected, seed, autos)?;
            let should_select = autos >= u32::from(ratio);
            let expected_selected = if should_select { 1 } else { 0 };
            if plan.selected.len() != expected_selected {
                return Err(format!(
                    "seed={seed} ratio boundary failed: ratio={ratio} running_auto={autos} selected={}",
                    plan.selected.len()
                ));
            }
            summary.ratio_checks += 1;
        }
    }

    let policy = policy(ACTIVE_CAP, 20, ResourceBudget::UNLIMITED)?;
    let mut snapshot = FleetSnapshot::new();
    for index in 0..19 {
        snapshot.running.push(worker(
            &format!("reservation-auto-running-{index}"),
            &format!("reservation-auto-owner-{index}"),
            ModelTier::Auto,
            ResourceCharge::ZERO,
        ));
    }
    snapshot.reservations.push(ReservationRecord {
        reservation_id: "auto-reservation-not-numerator".to_owned(),
        owner_id: OwnerId::new("reservation-owner"),
        reserved_slots: 1,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
    });
    snapshot.backlog.push(item(
        "reservation-sol",
        "reservation-sol-owner",
        "sol-repo",
        ModelTier::SolLow,
        ResourceCharge::ZERO,
        WorkState::Ready,
        0,
    ));
    let plan = FleetPlan::build(&snapshot, &policy)
        .map_err(|error| format!("seed={seed} Auto reservation case: {error}"))?;
    oracle::check(&snapshot, &policy, &plan.selected, seed, 19)?;
    if !plan.selected.is_empty()
        || !plan.decisions.iter().any(|decision| {
            decision.work_id.as_str() == "reservation-sol"
                && decision.result == DecisionResult::Blocked(BlockReason::SolLowRatio)
        })
    {
        return Err(format!(
            "seed={seed}: Auto reservation incorrectly justified a SolLow admission"
        ));
    }
    summary.ratio_checks += 1;
    check_attrition_replenishment(seed, summary)?;
    Ok(())
}

fn check_attrition_replenishment(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let policy = policy(ACTIVE_CAP, 20, ResourceBudget::UNLIMITED)?;
    let mut snapshot = FleetSnapshot::new();
    for index in 0..20 {
        snapshot.running.push(worker(
            &format!("attrition-sol-{index}"),
            &format!("attrition-sol-owner-{index}"),
            ModelTier::SolLow,
            ResourceCharge::ZERO,
        ));
    }
    for index in 0..ACTIVE_CAP {
        snapshot.backlog.push(item(
            &format!("attrition-auto-{index}"),
            &format!("attrition-auto-owner-{index}"),
            &format!("repo-{index}"),
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            u64::from(index),
        ));
    }
    snapshot.backlog.push(item(
        "attrition-new-sol",
        "attrition-new-sol-owner",
        "aaa-sol-repo",
        ModelTier::SolLow,
        ResourceCharge::ZERO,
        WorkState::Ready,
        0,
    ));
    let plan = FleetPlan::build(&snapshot, &policy)
        .map_err(|error| format!("seed={seed} attrition Auto replenishment: {error}"))?;
    oracle::check(&snapshot, &policy, &plan.selected, seed, 20)?;
    let auto_selected = plan
        .selected
        .iter()
        .filter(|allocation| allocation.model_tier == ModelTier::Auto)
        .count();
    let sol_selected = plan
        .selected
        .iter()
        .filter(|allocation| allocation.model_tier == ModelTier::SolLow)
        .count();
    let expected_auto = usize::from(ACTIVE_CAP - 20);
    if auto_selected != expected_auto || sol_selected != 0 || plan.selected.len() != expected_auto {
        return Err(format!(
            "seed={seed}: expected exactly {expected_auto} Auto allocations and no SolLow allocation after attrition, got auto={auto_selected} sol={sol_selected}"
        ));
    }
    let sol_decisions: Vec<_> = plan
        .decisions
        .iter()
        .filter(|decision| decision.work_id.as_str() == "attrition-new-sol")
        .collect();
    if sol_decisions.len() != 1
        || sol_decisions[0].result != DecisionResult::Blocked(BlockReason::SolLowRatio)
    {
        return Err(format!(
            "seed={seed}: post-attrition SolLow candidate did not have exactly one SolLowRatio decision"
        ));
    }
    summary.ratio_checks += 1;
    Ok(())
}

pub fn check_contract_boundaries(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let policy = policy(ACTIVE_CAP, 99, ResourceBudget::UNLIMITED)?;
    let mut duplicate_owner = FleetSnapshot::new();
    duplicate_owner.backlog.extend([
        item(
            "same-owner-first",
            "same-owner",
            "repo-a",
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            0,
        ),
        item(
            "same-owner-second",
            "same-owner",
            "repo-b",
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            1,
        ),
    ]);
    let plan = FleetPlan::build(&duplicate_owner, &policy)
        .map_err(|error| format!("seed={seed} duplicate owner: {error}"))?;
    oracle::check(&duplicate_owner, &policy, &plan.selected, seed, 0)?;
    if plan.selected.len() != 1
        || !plan.decisions.iter().any(|decision| {
            decision.work_id.as_str() == "same-owner-second"
                && decision.result == DecisionResult::Blocked(BlockReason::DuplicateOwner)
        })
    {
        return Err(format!("seed={seed}: duplicate owner was not excluded"));
    }
    summary.operations += 1;

    let mut full = FleetSnapshot::new();
    for index in 0..ACTIVE_CAP {
        full.running.push(worker(
            &format!("full-worker-{index}"),
            &format!("full-owner-{index}"),
            ModelTier::Auto,
            ResourceCharge::ZERO,
        ));
    }
    full.backlog.push(item(
        "over-cap",
        "over-cap-owner",
        "repo",
        ModelTier::Auto,
        ResourceCharge::ZERO,
        WorkState::Ready,
        0,
    ));
    let plan = FleetPlan::build(&full, &policy)
        .map_err(|error| format!("seed={seed} capacity boundary: {error}"))?;
    if !plan.selected.is_empty()
        || !plan.decisions.iter().any(|decision| {
            decision.work_id.as_str() == "over-cap"
                && decision.result == DecisionResult::Blocked(BlockReason::Capacity)
        })
    {
        return Err(format!("seed={seed}: active fleet capacity leaked"));
    }
    summary.operations += 1;

    check_budget_boundary(seed, summary)?;
    check_freeze_boundary(seed, summary)?;
    check_duplicate_work_boundary(seed, summary)?;
    check_mixed_state_duplicate_boundary(seed, summary)?;
    check_repo_fairness(seed, summary)?;
    Ok(())
}

fn check_budget_boundary(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog.push(item(
        "budget-overflow",
        "budget-owner",
        "repo",
        ModelTier::Auto,
        ResourceCharge {
            builds: 1,
            gpu_slots: 1,
            memory_bytes: 5,
            disk_bytes: 7,
        },
        WorkState::Ready,
        0,
    ));
    let limited = policy(
        ACTIVE_CAP,
        99,
        ResourceBudget {
            builds: 1,
            gpu_slots: 1,
            memory_bytes: 4,
            disk_bytes: 7,
        },
    )?;
    let plan = FleetPlan::build(&snapshot, &limited)
        .map_err(|error| format!("seed={seed} resource budget boundary: {error}"))?;
    if !plan.selected.is_empty()
        || !plan.decisions.iter().any(|decision| {
            decision.work_id.as_str() == "budget-overflow"
                && decision.result == DecisionResult::Blocked(BlockReason::ResourceBudget)
        })
    {
        return Err(format!("seed={seed}: resource budget leaked"));
    }
    summary.operations += 1;
    Ok(())
}

fn check_freeze_boundary(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let repairs = vec![RepairAction {
        description: "restore verified intake credentials".to_owned(),
    }];
    let mut snapshot = FleetSnapshot::new();
    snapshot.intake = IntakeState::Frozen {
        reason: "operator freeze".to_owned(),
        repairs: repairs.clone(),
    };
    snapshot.backlog.push(item(
        "frozen-item",
        "frozen-owner",
        "repo",
        ModelTier::Auto,
        ResourceCharge::ZERO,
        WorkState::Ready,
        0,
    ));
    let policy = policy(ACTIVE_CAP, 99, ResourceBudget::UNLIMITED)?;
    let plan = FleetPlan::build(&snapshot, &policy)
        .map_err(|error| format!("seed={seed} freeze boundary: {error}"))?;
    if !plan.selected.is_empty()
        || plan.repairs != repairs
        || plan.decisions.first().is_none_or(|decision| {
            decision.result != DecisionResult::Blocked(BlockReason::IntakeFrozen)
        })
    {
        return Err(format!(
            "seed={seed}: frozen intake lost repair guidance or admitted work"
        ));
    }
    summary.operations += 1;
    Ok(())
}

fn check_duplicate_work_boundary(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog.extend([
        item(
            "duplicate-id",
            "owner-a",
            "repo-a",
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            0,
        ),
        item(
            "duplicate-id",
            "owner-b",
            "repo-b",
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            1,
        ),
    ]);
    let policy = policy(ACTIVE_CAP, 99, ResourceBudget::UNLIMITED)?;
    let plan = FleetPlan::build(&snapshot, &policy)
        .map_err(|error| format!("seed={seed} duplicate work boundary: {error}"))?;
    if !plan.selected.is_empty()
        || plan.decisions.len() != 2
        || plan
            .decisions
            .iter()
            .any(|decision| decision.result != DecisionResult::Blocked(BlockReason::DuplicateWork))
    {
        return Err(format!(
            "seed={seed}: duplicate work ID was not fully blocked"
        ));
    }
    summary.operations += 1;
    Ok(())
}

fn check_mixed_state_duplicate_boundary(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog.extend([
        item(
            "mixed-duplicate",
            "mixed-ready-owner",
            "repo-a",
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            0,
        ),
        item(
            "mixed-duplicate",
            "mixed-parked-owner",
            "repo-b",
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Parked,
            1,
        ),
    ]);
    let policy = policy(ACTIVE_CAP, 99, ResourceBudget::UNLIMITED)?;
    let plan = FleetPlan::build(&snapshot, &policy)
        .map_err(|error| format!("seed={seed} mixed-state duplicate: {error}"))?;
    oracle::check(&snapshot, &policy, &plan.selected, seed, 1)?;
    let ready_blocked = plan
        .decisions
        .iter()
        .filter(|decision| {
            decision.work_id.as_str() == "mixed-duplicate"
                && decision.result == DecisionResult::Blocked(BlockReason::DuplicateWork)
        })
        .count();
    let nonready_blocked = plan
        .decisions
        .iter()
        .filter(|decision| {
            decision.work_id.as_str() == "mixed-duplicate"
                && decision.result == DecisionResult::Blocked(BlockReason::NotReady)
        })
        .count();
    if !plan.selected.is_empty() || ready_blocked != 1 || nonready_blocked != 1 {
        return Err(format!(
            "seed={seed}: mixed-state duplicate work identity was admitted or misreported"
        ));
    }
    summary.operations += 1;
    Ok(())
}

fn check_repo_fairness(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let mut snapshot = FleetSnapshot::new();
    for (id, repo, created) in [
        ("a-old", "repo-a", 0),
        ("b-old", "repo-b", 1),
        ("a-new", "repo-a", 2),
        ("c-old", "repo-c", 3),
        ("b-new", "repo-b", 4),
    ] {
        snapshot.backlog.push(item(
            id,
            id,
            repo,
            ModelTier::Auto,
            ResourceCharge::ZERO,
            WorkState::Ready,
            created,
        ));
    }
    let policy = policy(3, 99, ResourceBudget::UNLIMITED)?;
    let plan = FleetPlan::build(&snapshot, &policy)
        .map_err(|error| format!("seed={seed} repo fairness: {error}"))?;
    let repos: Vec<_> = plan
        .selected
        .iter()
        .map(|allocation| allocation.repo_id.as_str())
        .collect();
    if repos.len() != 3 || repos[0] != "repo-a" || repos[1] != "repo-b" || repos[2] != "repo-c" {
        return Err(format!("seed={seed}: repo fairness order was {repos:?}"));
    }
    summary.operations += 1;
    Ok(())
}

pub fn run_seed(seed: u64, summary: &mut Summary) -> Result<(), String> {
    let mut rng = Rng(seed);
    for round in 0..OPERATIONS_PER_SEED {
        let ratio = if rng.range(2) == 0 { 20 } else { 99 };
        let policy = policy(ACTIVE_CAP, ratio, ResourceBudget::UNLIMITED)?;
        let snapshot = make_snapshot(&mut rng, round, ratio)
            .map_err(|error| format!("seed={seed} round={round}: {error}"))?;
        let first = FleetPlan::build(&snapshot, &policy).map_err(|error| {
            format!(
                "seed={seed} round={round}: planner failed: {error}; trace={}",
                trace(&snapshot)
            )
        })?;
        let replay = FleetPlan::build(&snapshot, &policy).map_err(|error| {
            format!(
                "seed={seed} round={round}: replay failed: {error}; trace={}",
                trace(&snapshot)
            )
        })?;
        if first != replay {
            return Err(format!(
                "seed={seed} round={round}: planner replay was nondeterministic; trace={}",
                trace(&snapshot)
            ));
        }
        oracle::check(&snapshot, &policy, &first.selected, seed, round)?;
        check_decisions(&snapshot, &first, seed, round)?;
        summary.operations += 1;
        summary.selected_allocations += first.selected.len() as u64;
        summary.ratio_checks += 1;
    }
    Ok(())
}

fn make_snapshot(rng: &mut Rng, round: u32, ratio: u16) -> Result<FleetSnapshot, String> {
    let mut snapshot = FleetSnapshot::new();
    let auto_count = rng.range(u64::from(u32::from(ratio) * 2 + 1)) as u32;
    let spare_slots = rng.range(8) as u16;
    let sol_ceiling = auto_count / u32::from(ratio);
    let sol_count = if rng.range(4) == 0 {
        sol_ceiling + 1 + rng.range(4) as u32
    } else {
        rng.range(u64::from(sol_ceiling + 1)) as u32
    };
    let reserved_sol = if rng.range(4) == 0 {
        rng.range(u64::from(spare_slots + 1)) as u32
    } else {
        rng.range(u64::from(
            (sol_ceiling.saturating_sub(sol_count)).min(u32::from(spare_slots)) + 1,
        )) as u32
    };
    for index in 0..auto_count {
        snapshot.running.push(worker(
            &format!("w-{round}-a-{index}"),
            &format!("o-{round}-a-{index}"),
            ModelTier::Auto,
            resource(rng),
        ));
    }
    for index in 0..sol_count {
        snapshot.running.push(worker(
            &format!("w-{round}-s-{index}"),
            &format!("o-{round}-s-{index}"),
            ModelTier::SolLow,
            resource(rng),
        ));
    }
    let mut remaining_sol_reservations = reserved_sol;
    for index in 0..spare_slots {
        let tier = if remaining_sol_reservations > 0 {
            remaining_sol_reservations -= 1;
            ModelTier::SolLow
        } else {
            ModelTier::Auto
        };
        snapshot.reservations.push(ReservationRecord {
            reservation_id: format!("r-{round}-{index}"),
            owner_id: OwnerId::new(format!("o-{round}-r-{index}")),
            reserved_slots: 1,
            model_tier: tier,
            resources: resource(rng),
        });
    }
    let backlog = 1 + rng.range(12) as usize;
    for index in 0..backlog {
        let state = match rng.range(8) {
            0 => WorkState::Blocked,
            1 => WorkState::Parked,
            _ => WorkState::Ready,
        };
        let tier = if rng.range(4) == 0 {
            ModelTier::SolLow
        } else {
            ModelTier::Auto
        };
        let owner = if index > 0 && rng.range(7) == 0 {
            format!("o-{round}-a-{}", rng.range(u64::from(auto_count.max(1))))
        } else {
            format!("candidate-owner-{round}-{index}")
        };
        let work_id = if index > 0 && rng.range(11) == 0 {
            "candidate-work-0".to_owned()
        } else {
            format!("candidate-work-{round}-{index}")
        };
        snapshot.backlog.push(item(
            &work_id,
            &owner,
            &format!("repo-{}", rng.range(4)),
            tier,
            resource(rng),
            state,
            rng.range(10_000),
        ));
    }
    if rng.range(9) == 0 {
        snapshot.intake = IntakeState::Frozen {
            reason: "deterministic synthetic freeze".to_owned(),
            repairs: vec![RepairAction {
                description: "resolve the synthetic intake blocker".to_owned(),
            }],
        };
    }
    let active = snapshot.running.len() + snapshot.reservations.len();
    if active >= usize::from(ACTIVE_CAP) {
        return Err(format!(
            "generated active state unexpectedly exceeds cap ({active})"
        ));
    }
    Ok(snapshot)
}

fn check_decisions(
    snapshot: &FleetSnapshot,
    plan: &FleetPlan,
    seed: u64,
    round: u32,
) -> Result<(), String> {
    for work in &snapshot.backlog {
        let id = work.work_id.as_str();
        let row_count = snapshot
            .backlog
            .iter()
            .filter(|row| row.work_id.as_str() == id)
            .count();
        let rows = snapshot
            .backlog
            .iter()
            .filter(|row| row.work_id.as_str() == id);
        let ready_count = rows.filter(|row| row.state == WorkState::Ready).count();
        let decisions: Vec<_> = plan
            .decisions
            .iter()
            .filter(|decision| decision.work_id.as_str() == id)
            .collect();
        let selected_count = plan
            .selected
            .iter()
            .filter(|allocation| allocation.work_id.as_str() == id)
            .count();
        if decisions.len() != row_count {
            return Err(format!(
                "seed={seed} round={round}: work {id} has {row_count} backlog rows, {} decisions",
                decisions.len()
            ));
        }
        if selected_count > 1 || (row_count != 1 && selected_count != 0) {
            return Err(format!(
                "seed={seed} round={round}: work ID {id} selected more than once or despite duplicate backlog rows"
            ));
        }
        let selected_decisions = decisions
            .iter()
            .filter(|decision| decision.result == DecisionResult::Selected)
            .count();
        if selected_decisions != selected_count {
            return Err(format!(
                "seed={seed} round={round}: selected decision count differs from allocations for work {id}"
            ));
        }
        let ready_duplicate_decisions = decisions
            .iter()
            .filter(|decision| {
                decision.result == DecisionResult::Blocked(BlockReason::DuplicateWork)
            })
            .count();
        if ready_duplicate_decisions != if row_count > 1 { ready_count } else { 0 } {
            return Err(format!(
                "seed={seed} round={round}: duplicate-ready decisions are inconsistent for work {id}"
            ));
        }
        let nonready_decisions = decisions
            .iter()
            .filter(|decision| decision.result == DecisionResult::Blocked(BlockReason::NotReady))
            .count();
        if nonready_decisions != row_count - ready_count {
            return Err(format!(
                "seed={seed} round={round}: non-ready decisions are inconsistent for work {id}"
            ));
        }
        if ready_count == 0 && selected_count != 0 {
            return Err(format!(
                "seed={seed} round={round}: non-ready work {id} was selected"
            ));
        }
    }
    if let IntakeState::Frozen { repairs, .. } = &snapshot.intake {
        if !plan.selected.is_empty() || plan.repairs != *repairs {
            return Err(format!(
                "seed={seed} round={round}: frozen intake admitted work or lost repair guidance"
            ));
        }
    }
    Ok(())
}

fn trace(snapshot: &FleetSnapshot) -> String {
    let active_auto = snapshot
        .running
        .iter()
        .filter(|worker| worker.model_tier == ModelTier::Auto)
        .count();
    let active_sol = snapshot
        .running
        .iter()
        .filter(|worker| worker.model_tier == ModelTier::SolLow)
        .count();
    format!(
        "running_auto={active_auto} running_sol={active_sol} reservations={} backlog={}",
        snapshot.reservations.len(),
        snapshot.backlog.len()
    )
}

fn policy(cap: u16, ratio: u16, budgets: ResourceBudget) -> Result<FleetPolicy, String> {
    FleetPolicy::new(cap, ratio, budgets).map_err(|error| error.to_string())
}

fn worker(id: &str, owner: &str, tier: ModelTier, resources: ResourceCharge) -> WorkerRecord {
    WorkerRecord {
        worker_id: id.to_owned(),
        owner_id: OwnerId::new(owner),
        repo_id: RepoId::new("sample-repo"),
        role: Role::new("coding"),
        model_tier: tier,
        resources,
    }
}

fn item(
    work_id: &str,
    owner: &str,
    repo: &str,
    tier: ModelTier,
    resources: ResourceCharge,
    state: WorkState,
    created: u64,
) -> WorkItem {
    WorkItem::new(
        WorkId::new(work_id),
        OwnerId::new(owner),
        RepoId::new(repo),
        Role::new("coding"),
        Timestamp::from_millis(created),
        resources,
        tier,
    )
    .with_state(state)
}

fn resource(rng: &mut Rng) -> ResourceCharge {
    ResourceCharge {
        builds: rng.range(3) as u16,
        gpu_slots: rng.range(2) as u16,
        memory_bytes: rng.range(1 << 20),
        disk_bytes: rng.range(1 << 20),
    }
}

struct Rng(u64);

impl Rng {
    fn range(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (value ^ (value >> 31)) % bound
    }
}
