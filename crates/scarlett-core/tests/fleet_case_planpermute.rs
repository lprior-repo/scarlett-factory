use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId,
    ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
};

fn policy(cap: u16) -> FleetPolicy {
    FleetPolicy {
        global_cap: cap,
        sol_low_auto_ratio: 99,
        budgets: ResourceBudget::UNLIMITED,
    }
}

fn work(id: &str, owner: &str, repo: &str, role: &str, age: u64) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(owner),
        RepoId::new(repo),
        Role::new(role),
        Timestamp::from_millis(age),
        ResourceCharge::ZERO,
        ModelTier::Auto,
    )
}

fn backlog() -> Vec<WorkItem> {
    vec![
        work("alpha-old", "owner-alpha-old", "alpha", "builder", 10),
        work("alpha-new", "owner-alpha-new", "alpha", "builder", 20),
        work("beta-old", "owner-beta-old", "beta", "builder", 11),
        work("beta-new", "owner-beta-new", "beta", "builder", 21),
        work("gamma-only", "owner-gamma", "gamma", "builder", 12),
        work("review-alpha", "owner-review", "alpha", "reviewer", 1),
    ]
}

fn snapshot(backlog: Vec<WorkItem>) -> FleetSnapshot {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog = backlog;
    snapshot
}

#[test]
fn independent_backlog_permutations_produce_the_same_oldest_fair_plan() {
    let original = backlog();
    let reversed = original.iter().cloned().rev().collect();
    let interleaved = vec![
        original[2].clone(),
        original[5].clone(),
        original[0].clone(),
        original[4].clone(),
        original[1].clone(),
        original[3].clone(),
    ];

    let plans = [original, reversed, interleaved]
        .into_iter()
        .map(|items| FleetPlan::build(&snapshot(items), &policy(5)))
        .collect::<Result<Vec<_>, _>>();
    let Ok(plans) = plans else {
        panic!("valid independent snapshots must be plannable");
    };

    assert_eq!(plans[0], plans[1]);
    assert_eq!(plans[0], plans[2]);
    assert_eq!(
        plans[0]
            .selected
            .iter()
            .map(|allocation| allocation.work_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "alpha-old",
            "beta-old",
            "gamma-only",
            "alpha-new",
            "beta-new"
        ]
    );
    assert_eq!(plans[0].available_slots, 0);
    assert_eq!(plans[0].next_role_cursor, Some(Role::new("builder")));
    assert_eq!(plans[0].next_repo_cursor, Some(RepoId::new("beta")));
    assert_eq!(
        plans[0].decisions.last().map(|decision| &decision.result),
        Some(&DecisionResult::Blocked(BlockReason::Capacity))
    );
}

#[test]
fn conflicting_duplicate_work_ids_are_all_blocked_and_never_selected() {
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog = vec![
        WorkItem::new(
            WorkId::new("same-work"),
            OwnerId::new("owner-first"),
            RepoId::new("alpha"),
            Role::new("builder"),
            Timestamp::from_millis(1),
            ResourceCharge::ZERO,
            ModelTier::Auto,
        ),
        WorkItem::new(
            WorkId::new("same-work"),
            OwnerId::new("owner-second"),
            RepoId::new("omega"),
            Role::new("reviewer"),
            Timestamp::from_millis(99),
            ResourceCharge {
                builds: 1,
                gpu_slots: 2,
                memory_bytes: 3,
                disk_bytes: 4,
            },
            ModelTier::SolLow,
        ),
        work(
            "independent-work",
            "independent-owner",
            "beta",
            "builder",
            2,
        ),
    ];

    let Ok(plan) = FleetPlan::build(&snapshot, &policy(4)) else {
        panic!("a conflicting backlog identity must block the items, not the snapshot");
    };

    assert_eq!(plan.selected.len(), 1);
    assert_eq!(plan.selected[0].work_id.as_str(), "independent-work");
    assert_eq!(plan.selected[0].owner_id.as_str(), "independent-owner");
    let duplicates = plan
        .decisions
        .iter()
        .filter(|decision| decision.work_id.as_str() == "same-work")
        .collect::<Vec<_>>();
    assert_eq!(duplicates.len(), 2);
    assert!(
        duplicates
            .iter()
            .all(|decision| decision.result == DecisionResult::Blocked(BlockReason::DuplicateWork))
    );
    assert_eq!(plan.decisions.len(), snapshot.backlog.len());
    assert_eq!(plan.available_slots, 3);
}

#[test]
fn duplicate_backlog_owners_select_the_oldest_across_input_permutations() {
    let oldest = work("older", "shared-owner", "alpha", "builder", 10);
    let newer = work("newer", "shared-owner", "alpha", "builder", 20);
    let independent = work("independent", "independent-owner", "alpha", "builder", 15);
    let arrangements = [
        vec![newer.clone(), independent.clone(), oldest.clone()],
        vec![oldest, newer, independent],
    ];

    let results = arrangements
        .into_iter()
        .map(|items| FleetPlan::build(&snapshot(items), &policy(3)))
        .collect::<Result<Vec<_>, _>>();
    let Ok(plans) = results else {
        panic!("valid backlog owner conflicts must remain plannable");
    };

    assert_eq!(plans[0], plans[1]);
    assert_eq!(
        plans[0]
            .selected
            .iter()
            .map(|allocation| allocation.work_id.as_str())
            .collect::<Vec<_>>(),
        vec!["older", "independent"]
    );
    assert_eq!(
        plans[0]
            .decisions
            .iter()
            .find(|decision| decision.work_id.as_str() == "newer")
            .map(|decision| &decision.result),
        Some(&DecisionResult::Blocked(BlockReason::DuplicateOwner))
    );
    assert_eq!(plans[0].available_slots, 1);
}
