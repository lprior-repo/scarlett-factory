use std::sync::{Arc, Barrier, RwLock};
use std::thread;

use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetError, FleetPlan, FleetPolicy, FleetSnapshot, IntakeState,
    ModelTier, OwnerId, RepairAction, RepoId, ReservationRecord, ResourceBudget, ResourceCharge,
    Role, Timestamp, WorkId, WorkItem, WorkState, WorkerRecord,
};

const MAX_INPUT: usize = 4096;
const MAX_STEPS: usize = 32;
const MAX_BACKLOG: usize = 32;
const MAX_WORKERS: usize = 32;
const MAX_RESERVATIONS: usize = 32;
const GLOBAL_CAP: u16 = 128;
const CONCURRENT_READERS: usize = 3;
const CONCURRENT_ITERATIONS: usize = 32;
const BUDGET: ResourceBudget = ResourceBudget {
    builds: 32,
    gpu_slots: 16,
    memory_bytes: 4096,
    disk_bytes: 4096,
};

#[derive(Default)]
pub struct FleetPlannerCoverage {
    pub operations: usize,
    pub reservations: usize,
    pub attritions: usize,
    pub planning_errors: usize,
    pub successful_plans: usize,
}

pub fn fuzz_fleet_planner(data: &[u8]) {
    if data.is_empty() || data.len() > MAX_INPUT {
        return;
    }
    run_case(data);
}

pub fn check_fleet_planner_seed(data: &[u8]) -> FleetPlannerCoverage {
    assert!(!data.is_empty(), "planner seed is empty");
    assert!(data.len() <= MAX_INPUT, "planner seed exceeds input bound");
    let coverage = run_case(data);
    assert!(
        coverage.operations > 0,
        "planner seed contains no state transitions"
    );
    coverage
}

fn run_case(data: &[u8]) -> FleetPlannerCoverage {
    let mode = data[0] % 6;
    let mut snapshot = initial_snapshot(mode);
    let ratio = if mode & 1 == 0 { 20 } else { 99 };
    let policy = FleetPolicy::new(GLOBAL_CAP, ratio, BUDGET)
        .expect("bounded planner input uses supported policy values");
    let mut coverage = FleetPlannerCoverage::default();
    check_plan(&snapshot, &policy, &mut coverage);

    let steps = data.len().saturating_sub(1).min(MAX_STEPS);
    for (step, byte) in data.iter().skip(1).take(steps).copied().enumerate() {
        match byte % 7 {
            0 => reserve(&mut snapshot, byte, step, &mut coverage),
            1 => attrit(&mut snapshot, byte, &mut coverage),
            2 => add_backlog(&mut snapshot, byte, step),
            3 => add_worker(&mut snapshot, byte, step),
            4 => commit_plan(&mut snapshot, &policy, &mut coverage),
            5 => snapshot.reserved_slots = snapshot.reserved_slots.saturating_add(1),
            _ => toggle_intake(&mut snapshot),
        }
        coverage.operations += 1;
        check_plan(&snapshot, &policy, &mut coverage);
    }
    coverage
}

#[test]
fn planner_seed_exercises_reservation_attrition_and_malformed_recovery() {
    let coverage = check_fleet_planner_seed(&[1, 1, 0, 1]);
    assert_eq!(coverage.reservations, 1);
    assert_eq!(coverage.attritions, 2);
    assert_eq!(coverage.planning_errors, 1);
    assert_eq!(coverage.successful_plans, 3);
}

pub fn check_fleet_planner_concurrency(seed: u64) -> FleetPlannerCoverage {
    let mut initial = FleetSnapshot::new();
    for index in 0..20 {
        initial.running.push(worker(
            &format!("concurrent-auto-{index}"),
            &format!("concurrent-owner-{index}"),
            ModelTier::Auto,
            ResourceCharge::ZERO,
        ));
    }
    for index in 0..8 {
        initial.backlog.push(item(
            &format!("concurrent-work-{index}"),
            &format!("concurrent-work-owner-{index}"),
            &format!("concurrent-repo-{}", index % 3),
            if index % 4 == 0 {
                ModelTier::SolLow
            } else {
                ModelTier::Auto
            },
            ResourceCharge {
                builds: 1,
                gpu_slots: u16::from(index % 3 == 0),
                memory_bytes: 1,
                disk_bytes: 1,
            },
            WorkState::Ready,
            u64::from(u8::try_from(index / 3).expect("bounded concurrent index fits")),
        ));
    }
    let shared = Arc::new(RwLock::new(initial));
    let policy = Arc::new(
        FleetPolicy::new(GLOBAL_CAP, 20, BUDGET).expect("fixed concurrency policy is valid"),
    );
    let barrier = Arc::new(Barrier::new(CONCURRENT_READERS + 1));
    let mut readers = Vec::new();
    for _ in 0..CONCURRENT_READERS {
        let shared = Arc::clone(&shared);
        let policy = Arc::clone(&policy);
        let barrier = Arc::clone(&barrier);
        readers.push(thread::spawn(move || {
            let mut checked = FleetPlannerCoverage::default();
            for _ in 0..CONCURRENT_ITERATIONS {
                barrier.wait();
                let snapshot = shared
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                check_plan(&snapshot, &policy, &mut checked);
                barrier.wait();
            }
            checked
        }));
    }
    let shared_writer = Arc::clone(&shared);
    let writer_barrier = Arc::clone(&barrier);
    let writer = thread::spawn(move || {
        let mut reservations = 0;
        let mut attritions = 0;
        for step in 0..CONCURRENT_ITERATIONS {
            if step % 2 == 0 {
                let mut snapshot = shared_writer
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                snapshot.reservations.push(ReservationRecord {
                    reservation_id: format!("concurrent-reservation-{step}"),
                    owner_id: OwnerId::new("concurrent-owner-0"),
                    reserved_slots: 1,
                    model_tier: ModelTier::Auto,
                    resources: ResourceCharge::ZERO,
                });
                reservations += 1;
            } else {
                let mut snapshot = shared_writer
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !snapshot.reservations.is_empty() {
                    let index = (step
                        + usize::try_from(seed % 3).expect("small seed remainder fits"))
                        % snapshot.reservations.len();
                    snapshot.reservations.remove(index);
                }
                attritions += 1;
            }
            writer_barrier.wait();
            writer_barrier.wait();
        }
        (reservations, attritions)
    });
    let mut coverage = FleetPlannerCoverage::default();
    for reader in readers {
        let checked = reader.join().expect("concurrent planner reader joined");
        coverage.successful_plans += checked.successful_plans;
        coverage.planning_errors += checked.planning_errors;
    }
    let (reservations, attritions) = writer.join().expect("concurrent state writer joined");
    coverage.reservations = reservations;
    coverage.attritions = attritions;
    let final_snapshot = shared
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    check_plan(&final_snapshot, &policy, &mut coverage);
    assert_eq!(coverage.reservations, CONCURRENT_ITERATIONS / 2);
    assert_eq!(coverage.attritions, CONCURRENT_ITERATIONS / 2);
    assert_eq!(
        coverage.planning_errors,
        CONCURRENT_READERS * CONCURRENT_ITERATIONS / 2,
        "concurrent readers failed to observe malformed reservation snapshots"
    );
    coverage.operations = CONCURRENT_ITERATIONS * (CONCURRENT_READERS + 1);
    coverage
}
#[test]
fn planner_output_is_deterministic_for_identical_snapshots() {
    let initial = initial_snapshot(0);
    let policy = FleetPolicy::new(GLOBAL_CAP, 20, BUDGET).expect("concurrency policy is valid");
    let first = FleetPlan::build(&initial, &policy).expect("initial planner snapshot is valid");
    let second = FleetPlan::build(&initial, &policy).expect("replayed planner snapshot is valid");
    assert_eq!(
        first, second,
        "identical planner inputs must remain deterministic"
    );
    assert_eq!(
        first
            .selected
            .iter()
            .filter(|allocation| allocation.model_tier == ModelTier::SolLow)
            .count(),
        1,
        "20 running Auto workers permit one SolLow allocation"
    );
}
#[test]
fn planner_policy_observes_only_running_auto_for_sol_low_capacity() {
    let policy = FleetPolicy::new(GLOBAL_CAP, 20, BUDGET).expect("policy is valid");
    let mut snapshot = FleetSnapshot::new();
    for index in 0..19 {
        snapshot.running.push(worker(
            &format!("ratio-worker-{index}"),
            &format!("ratio-owner-{index}"),
            ModelTier::Auto,
            ResourceCharge::ZERO,
        ));
    }
    snapshot.reservations.push(ReservationRecord {
        reservation_id: "existing-sol-reservation".to_owned(),
        owner_id: OwnerId::new("existing-sol-owner"),
        reserved_slots: 1,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge::ZERO,
    });
    snapshot.backlog.push(item(
        "extra-sol-work",
        "extra-sol-owner",
        "extra-sol-repo",
        ModelTier::SolLow,
        ResourceCharge::ZERO,
        WorkState::Ready,
        0,
    ));
    let plan = FleetPlan::build(&snapshot, &policy).expect("snapshot is valid");
    assert!(
        plan.selected.is_empty(),
        "reservation incorrectly increased the running Auto ratio basis"
    );
}

#[test]
fn planner_seed_reaches_reservation_attrition_and_recovery() {
    let coverage = check_fleet_planner_seed(&[1, 1, 0, 1]);
    assert_eq!(coverage.reservations, 1);
    assert_eq!(coverage.attritions, 2);
    assert_eq!(coverage.planning_errors, 1);
    assert_eq!(coverage.successful_plans, 3);
}
#[test]
fn planner_concurrent_reservation_and_attrition_smoke() {
    let coverage = check_fleet_planner_concurrency(7);
    assert_eq!(
        coverage.successful_plans,
        CONCURRENT_READERS * CONCURRENT_ITERATIONS / 2 + 1
    );
    assert_eq!(
        coverage.planning_errors,
        CONCURRENT_READERS * CONCURRENT_ITERATIONS / 2
    );
    assert_eq!(coverage.reservations, CONCURRENT_ITERATIONS / 2);
    assert_eq!(coverage.attritions, CONCURRENT_ITERATIONS / 2);
}

fn initial_snapshot(mode: u8) -> FleetSnapshot {
    let mut snapshot = FleetSnapshot::new();
    match mode {
        0 => {
            for index in 0..20 {
                snapshot.running.push(worker(
                    &format!("initial-auto-{index}"),
                    &format!("initial-owner-{index}"),
                    ModelTier::Auto,
                    ResourceCharge::ZERO,
                ));
            }
            snapshot.backlog.push(item(
                "initial-sol",
                "initial-sol-owner",
                "repo-a",
                ModelTier::SolLow,
                ResourceCharge::ZERO,
                WorkState::Ready,
                0,
            ));
            snapshot.backlog.push(item(
                "initial-auto",
                "initial-auto-owner",
                "repo-b",
                ModelTier::Auto,
                ResourceCharge::ZERO,
                WorkState::Ready,
                0,
            ));
        }
        1 => {
            snapshot.running.push(worker(
                "duplicate-a",
                "shared-owner",
                ModelTier::Auto,
                ResourceCharge::ZERO,
            ));
            snapshot.running.push(worker(
                "duplicate-b",
                "shared-owner",
                ModelTier::Auto,
                ResourceCharge::ZERO,
            ));
        }
        2 => {
            snapshot.running.push(worker(
                "capacity-recovery-worker",
                "capacity-recovery-owner",
                ModelTier::Auto,
                ResourceCharge::ZERO,
            ));
            for index in 0..MAX_RESERVATIONS {
                snapshot.reservations.push(ReservationRecord {
                    reservation_id: format!("capacity-reservation-{index}"),
                    owner_id: OwnerId::new(format!("capacity-reservation-owner-{index}")),
                    reserved_slots: 4,
                    model_tier: ModelTier::Auto,
                    resources: ResourceCharge::ZERO,
                });
            }
        }
        3 => {
            for index in 0..100 {
                snapshot.running.push(worker(
                    &format!("ratio-auto-{index}"),
                    &format!("ratio-owner-{index}"),
                    ModelTier::Auto,
                    ResourceCharge::ZERO,
                ));
            }
            snapshot.backlog.push(item(
                "ratio-sol-work",
                "ratio-sol-owner",
                "ratio-sol-repo",
                ModelTier::SolLow,
                ResourceCharge::ZERO,
                WorkState::Ready,
                0,
            ));
        }
        4 => snapshot.running.push(worker(
            "over-budget",
            "over-budget-owner",
            ModelTier::Auto,
            ResourceCharge {
                builds: BUDGET.builds + 1,
                ..ResourceCharge::ZERO
            },
        )),
        _ => {
            snapshot.running.push(worker(
                "reserved-owner-worker",
                "shared-reservation-owner",
                ModelTier::Auto,
                ResourceCharge::ZERO,
            ));
            snapshot.reservations.push(ReservationRecord {
                reservation_id: "duplicate-owner-reservation".to_owned(),
                owner_id: OwnerId::new("shared-reservation-owner"),
                reserved_slots: 1,
                model_tier: ModelTier::Auto,
                resources: ResourceCharge::ZERO,
            });
        }
    }
    snapshot
}

fn check_plan(snapshot: &FleetSnapshot, policy: &FleetPolicy, coverage: &mut FleetPlannerCoverage) {
    let expected = expected_snapshot_error(snapshot, policy);
    if expected.is_some() {
        coverage.planning_errors += 1;
    }
    let first = FleetPlan::build(snapshot, policy);
    let replay = FleetPlan::build(snapshot, policy);
    assert_eq!(
        first, replay,
        "planner result changed for an identical snapshot"
    );
    match (expected, first) {
        (Some(expected), Err(actual)) => {
            assert_eq!(actual, expected, "unexpected snapshot rejection")
        }
        (Some(expected), Ok(_)) => panic!("planner accepted malformed snapshot: {expected}"),
        (None, Err(actual)) => panic!("planner rejected admissible snapshot: {actual}"),
        (None, Ok(plan)) => {
            verify_plan(snapshot, policy, &plan);
            coverage.successful_plans += 1;
        }
    }
}

fn expected_snapshot_error(snapshot: &FleetSnapshot, policy: &FleetPolicy) -> Option<FleetError> {
    if snapshot.reserved_slots > 0 {
        return Some(FleetError::UnclassifiedReservations(
            snapshot.reserved_slots,
        ));
    }
    let mut slots = u32::from(snapshot.reserved_slots);
    let mut resources = [0u128; 4];
    let mut owners = Vec::new();
    for worker in &snapshot.running {
        slots += 1;
        add_charge(&mut resources, worker.resources);
        if owners.contains(&worker.owner_id.as_str()) {
            return Some(FleetError::DuplicateOwner);
        }
        owners.push(worker.owner_id.as_str());
    }
    for reservation in &snapshot.reservations {
        slots += u32::from(reservation.reserved_slots);
        add_charge(
            &mut resources,
            reservation
                .resources
                .checked_mul(reservation.reserved_slots)
                .expect("bounded reservation charge multiplication fits"),
        );
        if reservation.reserved_slots > 0 {
            if owners.contains(&reservation.owner_id.as_str()) {
                return Some(FleetError::DuplicateOwner);
            }
            owners.push(reservation.owner_id.as_str());
        }
    }
    if slots > u32::from(policy.global_cap) {
        return Some(FleetError::OverCapacity {
            used: slots,
            cap: policy.global_cap,
        });
    }
    if !within(resources, policy.budgets) {
        return Some(FleetError::ExistingResourceOverBudget);
    }
    None
}

fn verify_plan(snapshot: &FleetSnapshot, policy: &FleetPolicy, plan: &FleetPlan) {
    assert_eq!(
        snapshot.reserved_slots, 0,
        "legacy unclassified reservations must fail closed"
    );
    let mut slots = u32::from(snapshot.reserved_slots);
    let mut resources = [0u128; 4];
    let mut running_auto = 0u32;
    let mut existing_sol = 0u32;
    let mut owners = Vec::new();
    let mut work_ids = Vec::new();
    let mut selected_sol = 0u32;
    for worker in &snapshot.running {
        slots += 1;
        add_charge(&mut resources, worker.resources);
        owners.push(worker.owner_id.as_str());
        if worker.model_tier == ModelTier::Auto {
            running_auto += 1;
        } else {
            existing_sol += 1;
        }
    }
    for reservation in &snapshot.reservations {
        slots += u32::from(reservation.reserved_slots);
        let Some(scaled) = reservation
            .resources
            .checked_mul(reservation.reserved_slots)
        else {
            panic!("checked reservation multiplication failed after valid plan");
        };
        add_charge(&mut resources, scaled);
        if reservation.reserved_slots > 0 {
            owners.push(reservation.owner_id.as_str());
        }
        if reservation.model_tier == ModelTier::SolLow {
            existing_sol += u32::from(reservation.reserved_slots);
        }
    }
    for work in &snapshot.backlog {
        assert!(
            plan.decisions
                .iter()
                .any(|decision| decision.work_id == work.work_id),
            "backlog work has no decision"
        );
    }
    assert!(
        plan.decisions.iter().all(|decision| snapshot
            .backlog
            .iter()
            .any(|work| work.work_id == decision.work_id)),
        "plan contains a decision for unknown work"
    );
    for allocation in &plan.selected {
        assert!(
            !owners.contains(&allocation.owner_id.as_str()),
            "selected owner already active"
        );
        assert!(
            !work_ids.contains(&allocation.work_id.as_str()),
            "selected work identity repeated"
        );
        owners.push(allocation.owner_id.as_str());
        work_ids.push(allocation.work_id.as_str());
        let source_count = snapshot
            .backlog
            .iter()
            .filter(|work| {
                work.state == WorkState::Ready
                    && work.work_id == allocation.work_id
                    && work.owner_id == allocation.owner_id
                    && work.repo_id == allocation.repo_id
                    && work.role == allocation.role
                    && work.model_tier == allocation.model_tier
                    && work.requested_resources == allocation.resources
            })
            .count();
        assert_eq!(
            source_count, 1,
            "allocation must identify one unique ready backlog item"
        );
        slots += 1;
        add_charge(&mut resources, allocation.resources);
        if allocation.model_tier == ModelTier::SolLow {
            selected_sol += 1;
        }
    }
    assert!(
        slots <= u32::from(policy.global_cap),
        "planned slots exceed global capacity"
    );
    let sol_capacity = running_auto / u32::from(policy.sol_low_auto_ratio);
    assert!(
        if existing_sol >= sol_capacity {
            selected_sol == 0
        } else {
            existing_sol + selected_sol <= sol_capacity
        },
        "SolLow admission ignored observed running Auto or existing reservations"
    );
    assert!(
        within(resources, policy.budgets),
        "planned resources exceed hard budgets"
    );
    assert_eq!(
        plan.available_slots,
        u16::try_from(u32::from(policy.global_cap) - slots)
            .expect("bounded capacity fits u16"),
        "available slot count excludes newly planned allocations"
    );
    if matches!(snapshot.intake, IntakeState::Frozen { .. }) {
        assert!(plan.selected.is_empty(), "frozen intake admitted work");
    }
    let selected_decisions = plan
        .decisions
        .iter()
        .filter(|decision| decision.result == DecisionResult::Selected)
        .count();
    assert_eq!(
        selected_decisions,
        plan.selected.len(),
        "selection decisions and allocations disagree"
    );
    for work in &snapshot.backlog {
        if work.state != WorkState::Ready {
            assert!(
                plan.decisions.iter().any(|decision| {
                    decision.work_id == work.work_id
                        && decision.result == DecisionResult::Blocked(BlockReason::NotReady)
                }),
                "non-ready backlog item was not blocked"
            );
        }
    }
}

fn add_charge(total: &mut [u128; 4], charge: ResourceCharge) {
    total[0] += u128::from(charge.builds);
    total[1] += u128::from(charge.gpu_slots);
    total[2] += u128::from(charge.memory_bytes);
    total[3] += u128::from(charge.disk_bytes);
}

fn within(total: [u128; 4], budget: ResourceBudget) -> bool {
    total[0] <= u128::from(budget.builds)
        && total[1] <= u128::from(budget.gpu_slots)
        && total[2] <= u128::from(budget.memory_bytes)
        && total[3] <= u128::from(budget.disk_bytes)
}

fn reserve(
    snapshot: &mut FleetSnapshot,
    byte: u8,
    step: usize,
    coverage: &mut FleetPlannerCoverage,
) {
    if snapshot.reservations.len() >= MAX_RESERVATIONS
        || snapshot.running.len() + snapshot.reservations.len() >= 64
    {
        return;
    }
    let owner = if byte & 8 == 0 {
        format!("reservation-owner-{step}")
    } else {
        snapshot.running.first().map_or_else(
            || "shared-event-owner".to_owned(),
            |worker| worker.owner_id.as_str().to_owned(),
        )
    };
    snapshot.reservations.push(ReservationRecord {
        reservation_id: format!("event-reservation-{step}"),
        owner_id: OwnerId::new(owner),
        reserved_slots: if byte & 16 == 0 { 1 } else { 2 },
        model_tier: if byte & 32 == 0 {
            ModelTier::Auto
        } else {
            ModelTier::SolLow
        },
        resources: charge_from(byte),
    });
    coverage.reservations += 1;
}

fn attrit(snapshot: &mut FleetSnapshot, byte: u8, coverage: &mut FleetPlannerCoverage) {
    if byte & 8 == 0 && !snapshot.running.is_empty() {
        let index = usize::from(byte) % snapshot.running.len();
        snapshot.running.remove(index);
        coverage.attritions += 1;
    } else if !snapshot.reservations.is_empty() {
        let index = usize::from(byte) % snapshot.reservations.len();
        if snapshot.reservations[index].reserved_slots > 1 {
            snapshot.reservations[index].reserved_slots -= 1;
        } else {
            snapshot.reservations.remove(index);
        }
        coverage.attritions += 1;
    } else if !snapshot.running.is_empty() {
        snapshot.running.pop();
        coverage.attritions += 1;
    } else if snapshot.reserved_slots > 0 {
        snapshot.reserved_slots -= 1;
        coverage.attritions += 1;
    }
}

fn add_backlog(snapshot: &mut FleetSnapshot, byte: u8, step: usize) {
    if snapshot.backlog.len() >= MAX_BACKLOG {
        snapshot.backlog.remove(0);
    }
    let owner = if byte & 8 == 0 {
        format!("event-work-owner-{step}")
    } else {
        snapshot.running.first().map_or_else(
            || "shared-event-owner".to_owned(),
            |worker| worker.owner_id.as_str().to_owned(),
        )
    };
    let work_id = if byte & 16 == 0 {
        format!("event-work-{step}")
    } else {
        "repeated-event-work".to_owned()
    };
    let state = match byte >> 5 {
        0 => WorkState::Blocked,
        1 => WorkState::Parked,
        _ => WorkState::Ready,
    };
    snapshot.backlog.push(item(
        &work_id,
        &owner,
        &format!("repo-{}", step % 3),
        if byte & 32 == 0 {
            ModelTier::Auto
        } else {
            ModelTier::SolLow
        },
        charge_from(byte),
        state,
        step as u64,
    ));
}

fn add_worker(snapshot: &mut FleetSnapshot, byte: u8, step: usize) {
    if snapshot.running.len() >= MAX_WORKERS {
        return;
    }
    let owner = if byte & 8 == 0 {
        format!("event-worker-owner-{step}")
    } else {
        snapshot.running.first().map_or_else(
            || "shared-event-owner".to_owned(),
            |worker| worker.owner_id.as_str().to_owned(),
        )
    };
    snapshot.running.push(worker(
        &format!("event-worker-{step}"),
        &owner,
        if byte & 16 == 0 {
            ModelTier::Auto
        } else {
            ModelTier::SolLow
        },
        charge_from(byte),
    ));
}

fn commit_plan(
    snapshot: &mut FleetSnapshot,
    policy: &FleetPolicy,
    coverage: &mut FleetPlannerCoverage,
) {
    if snapshot.reservations.len() >= MAX_RESERVATIONS
        || snapshot.running.len() + snapshot.reservations.len() >= 64
    {
        return;
    }
    let Ok(plan) = FleetPlan::build(snapshot, policy) else {
        return;
    };
    for allocation in plan.selected.iter().take(2) {
        if snapshot.reservations.len() >= MAX_RESERVATIONS
            || snapshot.running.len() + snapshot.reservations.len() >= 64
        {
            break;
        }
        snapshot.reservations.push(ReservationRecord {
            reservation_id: format!("committed-{}", allocation.work_id.as_str()),
            owner_id: allocation.owner_id.clone(),
            reserved_slots: 1,
            model_tier: allocation.model_tier,
            resources: allocation.resources,
        });
        snapshot
            .backlog
            .retain(|work| work.work_id != allocation.work_id);
    }
    if !plan.selected.is_empty() {
        coverage.reservations += plan.selected.len().min(2);
    }
}

fn toggle_intake(snapshot: &mut FleetSnapshot) {
    snapshot.intake = if matches!(snapshot.intake, IntakeState::Open) {
        IntakeState::Frozen {
            reason: "fuzz scenario freeze".to_owned(),
            repairs: vec![RepairAction {
                description: "clear fuzz scenario freeze".to_owned(),
            }],
        }
    } else {
        IntakeState::Open
    };
}

fn charge_from(byte: u8) -> ResourceCharge {
    ResourceCharge {
        builds: u16::from(byte & 7),
        gpu_slots: u16::from((byte >> 3) & 3),
        memory_bytes: u64::from((byte >> 2) & 31),
        disk_bytes: u64::from((byte >> 1) & 31),
    }
}

fn worker(id: &str, owner: &str, tier: ModelTier, resources: ResourceCharge) -> WorkerRecord {
    WorkerRecord {
        worker_id: id.to_owned(),
        owner_id: OwnerId::new(owner),
        repo_id: RepoId::new("planner-fuzz-repo"),
        role: Role::new("coding"),
        model_tier: tier,
        resources,
    }
}

fn item(
    id: &str,
    owner: &str,
    repo: &str,
    tier: ModelTier,
    resources: ResourceCharge,
    state: WorkState,
    created: u64,
) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(owner),
        RepoId::new(repo),
        Role::new("coding"),
        Timestamp::from_millis(created),
        resources,
        tier,
    )
    .with_state(state)
}
