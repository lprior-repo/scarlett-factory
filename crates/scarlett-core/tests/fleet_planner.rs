use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, IntakeState, ModelTier,
    OwnerId, RepairAction, RepoId, ReservationRecord, ResourceBudget, ResourceCharge, Role,
    Timestamp, WorkId, WorkItem, WorkState, WorkerRecord,
};

fn policy(cap: u16, ratio: u16, budget: ResourceBudget) -> FleetPolicy {
    FleetPolicy::new(cap, ratio, budget).unwrap()
}

fn work(id: &str, owner: &str, repo: &str, age: u64, tier: ModelTier) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(owner),
        RepoId::new(repo),
        Role::new("builder"),
        Timestamp::from_millis(age),
        ResourceCharge::ZERO,
        tier,
    )
}

fn worker(id: &str, owner: &str, tier: ModelTier, resources: ResourceCharge) -> WorkerRecord {
    WorkerRecord {
        worker_id: id.to_owned(),
        owner_id: OwnerId::new(owner),
        repo_id: RepoId::new("repo"),
        role: Role::new("builder"),
        model_tier: tier,
        resources,
    }
}

#[test]
fn cap_and_ratio_policy_boundaries_are_explicit() {
    assert!(FleetPolicy::new(0, 99, ResourceBudget::UNLIMITED).is_err());
    assert!(FleetPolicy::new(401, 99, ResourceBudget::UNLIMITED).is_err());
    assert!(FleetPolicy::new(400, 98, ResourceBudget::UNLIMITED).is_err());
    assert_eq!(policy(400, 20, ResourceBudget::UNLIMITED).global_cap, 400);
    assert_eq!(policy(400, 99, ResourceBudget::UNLIMITED).global_cap, 400);

    let trial = policy(400, 20, ResourceBudget::UNLIMITED);
    assert_eq!(trial.sol_low_capacity(19), 0);
    assert!(!trial.allows_sol_low(19, 0));
    assert_eq!(trial.sol_low_capacity(20), 1);
    assert!(trial.allows_sol_low(20, 0));
    assert!(!trial.allows_sol_low(20, 1));

    let default = policy(400, 99, ResourceBudget::UNLIMITED);
    assert_eq!(default.sol_low_capacity(98), 0);
    assert_eq!(default.sol_low_capacity(99), 1);
    assert!(default.allows_sol_low(99, 0));
}

#[test]
fn reservations_charge_capacity_budget_and_sol_low_ratio_but_not_auto_numerator() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.running = (0..20)
        .map(|index| {
            worker(
                &format!("auto-{index}"),
                &format!("owner-{index}"),
                ModelTier::Auto,
                ResourceCharge::ZERO,
            )
        })
        .collect();
    snapshot.reservations.push(ReservationRecord {
        reservation_id: "sol-reservation".to_owned(),
        owner_id: OwnerId::new("reserved-owner"),
        reserved_slots: 1,
        model_tier: ModelTier::SolLow,
        resources: ResourceCharge::ZERO,
    });
    snapshot
        .backlog
        .push(work("sol", "candidate-owner", "repo", 1, ModelTier::SolLow));
    let plan = FleetPlan::build(&snapshot, &policy(30, 20, ResourceBudget::UNLIMITED)).unwrap();
    assert_eq!(plan.available_slots, 9);
    assert!(plan.selected.is_empty());
    assert_eq!(
        plan.decisions[0].result,
        DecisionResult::Blocked(BlockReason::SolLowRatio)
    );

    snapshot.reservations.clear();
    let plan = FleetPlan::build(&snapshot, &policy(21, 20, ResourceBudget::UNLIMITED)).unwrap();
    assert_eq!(plan.selected.len(), 1);
    assert_eq!(plan.available_slots, 0);
}

#[test]
fn reservation_resources_are_charged_per_slot() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.reservations.push(ReservationRecord {
        reservation_id: "reservation".to_owned(),
        owner_id: OwnerId::new("reserved-owner"),
        reserved_slots: 2,
        model_tier: ModelTier::Auto,
        resources: ResourceCharge {
            builds: 1,
            gpu_slots: 0,
            memory_bytes: 0,
            disk_bytes: 0,
        },
    });
    snapshot.backlog.push(WorkItem::new(
        WorkId::new("candidate"),
        OwnerId::new("candidate-owner"),
        RepoId::new("repo"),
        Role::new("builder"),
        Timestamp::from_millis(1),
        ResourceCharge {
            builds: 1,
            ..ResourceCharge::ZERO
        },
        ModelTier::Auto,
    ));
    let plan = FleetPlan::build(
        &snapshot,
        &policy(
            10,
            99,
            ResourceBudget {
                builds: 2,
                ..ResourceBudget::UNLIMITED
            },
        ),
    )
    .unwrap();
    assert!(plan.selected.is_empty());
    assert_eq!(
        plan.decisions[0].result,
        DecisionResult::Blocked(BlockReason::ResourceBudget)
    );
    assert_eq!(plan.available_slots, 8);
}

#[test]
fn auto_work_replenishes_after_sol_low_attrition_without_admitting_more_sol_low() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.running = vec![
        worker("auto", "auto-owner", ModelTier::Auto, ResourceCharge::ZERO),
        worker(
            "sol-one",
            "sol-owner-one",
            ModelTier::SolLow,
            ResourceCharge::ZERO,
        ),
        worker(
            "sol-two",
            "sol-owner-two",
            ModelTier::SolLow,
            ResourceCharge::ZERO,
        ),
    ];
    snapshot.backlog = vec![
        work(
            "auto-replenish",
            "auto-new-owner",
            "repo-a",
            1,
            ModelTier::Auto,
        ),
        work("sol-new", "sol-new-owner", "repo-b", 2, ModelTier::SolLow),
    ];
    let plan = FleetPlan::build(&snapshot, &policy(10, 99, ResourceBudget::UNLIMITED)).unwrap();
    assert_eq!(plan.selected.len(), 1);
    assert_eq!(plan.selected[0].work_id.as_str(), "auto-replenish");
    assert_eq!(plan.available_slots, 6);
    assert_eq!(
        plan.decisions
            .iter()
            .find(|decision| decision.work_id.as_str() == "sol-new")
            .map(|decision| &decision.result),
        Some(&DecisionResult::Blocked(BlockReason::SolLowRatio))
    );
    assert_eq!(snapshot.running.len(), 3);
}

#[test]
fn unclassified_reserved_slots_fail_closed_instead_of_dropping_charges() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.reserved_slots = 1;
    let error = FleetPlan::build(&snapshot, &policy(10, 99, ResourceBudget::UNLIMITED));
    assert!(matches!(
        error,
        Err(scarlett_core::fleet::FleetError::UnclassifiedReservations(
            1
        ))
    ));
}

#[test]
fn blocked_and_parked_backlog_never_consumes_capacity_or_ratio() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog = vec![
        work("blocked", "owner-blocked", "repo-a", 1, ModelTier::SolLow)
            .with_state(WorkState::Blocked),
        work("parked", "owner-parked", "repo-b", 2, ModelTier::SolLow)
            .with_state(WorkState::Parked),
        work("auto", "owner-auto", "repo-a", 3, ModelTier::Auto),
    ];
    let plan = FleetPlan::build(&snapshot, &policy(1, 20, ResourceBudget::UNLIMITED)).unwrap();
    assert_eq!(plan.selected.len(), 1);
    assert_eq!(plan.selected[0].work_id.as_str(), "auto");
    assert_eq!(plan.available_slots, 0);
    assert_eq!(
        plan.decisions
            .iter()
            .filter(|decision| decision.result == DecisionResult::Blocked(BlockReason::NotReady))
            .count(),
        2
    );
}

#[test]
fn resource_budgets_reject_without_partial_charge() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.running.push(worker(
        "running",
        "running-owner",
        ModelTier::Auto,
        ResourceCharge {
            builds: 1,
            gpu_slots: 1,
            memory_bytes: 100,
            disk_bytes: 10,
        },
    ));
    snapshot.backlog.push(WorkItem::new(
        WorkId::new("candidate"),
        OwnerId::new("candidate-owner"),
        RepoId::new("repo"),
        Role::new("builder"),
        Timestamp::from_millis(1),
        ResourceCharge {
            builds: 1,
            gpu_slots: 0,
            memory_bytes: 20,
            disk_bytes: 1,
        },
        ModelTier::Auto,
    ));
    let plan = FleetPlan::build(
        &snapshot,
        &policy(
            10,
            99,
            ResourceBudget {
                builds: 1,
                gpu_slots: 1,
                memory_bytes: 200,
                disk_bytes: 11,
            },
        ),
    )
    .unwrap();
    assert!(plan.selected.is_empty());
    assert_eq!(
        plan.decisions[0].result,
        DecisionResult::Blocked(BlockReason::ResourceBudget)
    );
    assert_eq!(plan.available_slots, 9);
}

#[test]
fn frozen_intake_returns_repairs_without_admitting_work() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.intake = IntakeState::Frozen {
        reason: "disk pressure".to_owned(),
        repairs: vec![RepairAction {
            description: "free disk".to_owned(),
        }],
    };
    snapshot
        .backlog
        .push(work("candidate", "owner", "repo", 1, ModelTier::Auto));
    let plan = FleetPlan::build(&snapshot, &policy(10, 99, ResourceBudget::UNLIMITED)).unwrap();
    assert!(plan.selected.is_empty());
    assert_eq!(
        plan.decisions[0].result,
        DecisionResult::Blocked(BlockReason::IntakeFrozen)
    );
    assert_eq!(plan.repairs[0].description, "free disk");
}

#[test]
fn persisted_cursors_rotate_roles_and_repos_across_churn() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog = vec![
        work("a-one", "owner-a-one", "repo-a", 1, ModelTier::Auto),
        work("b-one", "owner-b-one", "repo-b", 2, ModelTier::Auto),
        work("b-two", "owner-b-two", "repo-b", 3, ModelTier::Auto),
    ];
    let policy = policy(1, 99, ResourceBudget::UNLIMITED);
    let first = FleetPlan::build(&snapshot, &policy).unwrap();
    assert_eq!(first.selected[0].work_id.as_str(), "a-one");
    snapshot.role_cursor = first.next_role_cursor;
    snapshot.repo_cursor = first.next_repo_cursor;
    snapshot
        .backlog
        .retain(|item| item.work_id.as_str() != "a-one");
    snapshot
        .backlog
        .push(work("a-next", "owner-a-next", "repo-a", 4, ModelTier::Auto));

    let second = FleetPlan::build(&snapshot, &policy).unwrap();
    assert_eq!(second.selected[0].work_id.as_str(), "b-one");
    snapshot.role_cursor = second.next_role_cursor;
    snapshot.repo_cursor = second.next_repo_cursor;
    snapshot
        .backlog
        .retain(|item| item.work_id.as_str() != "b-one");
    snapshot
        .backlog
        .push(work("b-next", "owner-b-next", "repo-b", 5, ModelTier::Auto));

    let third = FleetPlan::build(&snapshot, &policy).unwrap();
    assert_eq!(third.selected[0].work_id.as_str(), "a-next");
}

#[test]
fn absent_cursors_and_frozen_cycles_remain_deterministic_and_repairable() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog = vec![
        work("role-a", "owner-a", "repo-a", 1, ModelTier::Auto),
        WorkItem::new(
            WorkId::new("role-b"),
            OwnerId::new("owner-b"),
            RepoId::new("repo-b"),
            Role::new("reviewer"),
            Timestamp::from_millis(2),
            ResourceCharge::ZERO,
            ModelTier::Auto,
        ),
    ];
    let policy = policy(1, 99, ResourceBudget::UNLIMITED);
    let first = FleetPlan::build(&snapshot, &policy).unwrap();
    assert_eq!(first.selected[0].work_id.as_str(), "role-a");
    snapshot.role_cursor = Some(Role::new("missing-role"));
    snapshot.repo_cursor = Some(RepoId::new("missing-repo"));
    let next = FleetPlan::build(&snapshot, &policy).unwrap();
    assert_eq!(next.selected[0].work_id.as_str(), "role-b");

    snapshot.intake = IntakeState::Frozen {
        reason: "manual pause".to_owned(),
        repairs: vec![RepairAction {
            description: "unfreeze after review".to_owned(),
        }],
    };
    let frozen_first = FleetPlan::build(&snapshot, &policy).unwrap();
    let frozen_second = FleetPlan::build(&snapshot, &policy).unwrap();
    assert!(frozen_first.selected.is_empty());
    assert!(frozen_second.selected.is_empty());
    assert_eq!(frozen_first.repairs, frozen_second.repairs);
    assert_eq!(
        frozen_second.repairs[0].description,
        "unfreeze after review"
    );
    assert_eq!(frozen_first.next_repo_cursor, snapshot.repo_cursor);
    assert_eq!(frozen_first.next_role_cursor, snapshot.role_cursor);
    assert_eq!(frozen_second.next_repo_cursor, snapshot.repo_cursor);
    assert_eq!(frozen_second.next_role_cursor, snapshot.role_cursor);
}


#[test]
fn duplicate_owners_fail_closed_and_repo_order_is_fair() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.running.push(worker(
        "active",
        "same-owner",
        ModelTier::Auto,
        ResourceCharge::ZERO,
    ));
    snapshot.backlog.push(work(
        "duplicate",
        "same-owner",
        "repo-a",
        1,
        ModelTier::Auto,
    ));
    let plan = FleetPlan::build(&snapshot, &policy(10, 99, ResourceBudget::UNLIMITED)).unwrap();
    assert_eq!(
        plan.decisions[0].result,
        DecisionResult::Blocked(BlockReason::DuplicateOwner)
    );

    snapshot.running.clear();
    snapshot.backlog = vec![
        work("a1", "owner-a1", "repo-a", 1, ModelTier::Auto),
        work("a2", "owner-a2", "repo-a", 2, ModelTier::Auto),
        work("b1", "owner-b1", "repo-b", 3, ModelTier::Auto),
    ];
    let plan = FleetPlan::build(&snapshot, &policy(2, 99, ResourceBudget::UNLIMITED)).unwrap();
    assert_eq!(
        plan.selected
            .iter()
            .map(|item| item.work_id.as_str())
            .collect::<Vec<_>>(),
        vec!["a1", "b1"]
    );
}
