use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId,
    ReservationRecord, ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkState, WorkerRecord,
};

fn planner_drift_worker(index: usize, tier: ModelTier) -> WorkerRecord {
    let (worker_id, role) = match tier {
        ModelTier::Auto => (format!("auto-{index}"), "builder"),
        ModelTier::SolLow => (format!("director-{index}"), "director"),
        tier => (format!("{tier:?}-{index}"), "builder"),
    };
    WorkerRecord {
        worker_id,
        owner_id: OwnerId::new(format!("owner-{tier:?}-{index}")),
        repo_id: RepoId::new("repo-live"),
        role: Role::new(role),
        model_tier: tier,
        resources: ResourceCharge::ZERO,
    }
}

fn planner_drift_work(id: &str, repo: &str, state: WorkState, tier: ModelTier) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(format!("owner-{id}")),
        RepoId::new(repo),
        Role::new("builder"),
        Timestamp::from_millis(1),
        ResourceCharge::ZERO,
        tier,
    )
    .with_state(state)
}

fn planner_drift_policy() -> Option<FleetPolicy> {
    FleetPolicy::new(400, 20, ResourceBudget::UNLIMITED).ok()
}

fn planner_drift_build(snapshot: &FleetSnapshot, policy: &FleetPolicy) -> Option<FleetPlan> {
    FleetPlan::build(snapshot, policy).ok()
}

fn decision_for<'a>(plan: &'a FleetPlan, id: &str) -> Option<&'a DecisionResult> {
    plan.decisions
        .iter()
        .find(|decision| decision.work_id.as_str() == id)
        .map(|decision| &decision.result)
}

#[test]
fn mass_attrition_keeps_running_workers_and_ramps_ratio_without_counting_planned_auto_or_stale_reservations()
 {
    let Some(policy) = planner_drift_policy() else {
        assert!(false, "400-worker policy is valid");
        return;
    };
    let mut snapshot = FleetSnapshot::new();
    snapshot.running = (0..396)
        .map(|index| planner_drift_worker(index, ModelTier::Auto))
        .chain((0..4).map(|index| planner_drift_worker(index, ModelTier::SolLow)))
        .collect();
    snapshot.backlog = vec![
        planner_drift_work("at-cap-auto", "repo-a", WorkState::Ready, ModelTier::Auto),
        planner_drift_work("at-cap-sol", "repo-b", WorkState::Ready, ModelTier::SolLow),
    ];

    let full_fleet = snapshot.running.clone();
    let directors = full_fleet
        .iter()
        .filter(|worker| worker.model_tier == ModelTier::SolLow)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        full_fleet
            .iter()
            .filter(|worker| worker.model_tier == ModelTier::Auto)
            .count(),
        396
    );
    assert_eq!(
        full_fleet
            .iter()
            .filter(|worker| worker.model_tier == ModelTier::SolLow)
            .count(),
        4
    );
    let Some(full_plan) = planner_drift_build(&snapshot, &policy) else {
        assert!(false, "full observed fleet is valid");
        return;
    };
    assert_eq!(full_plan.available_slots, 0);
    assert!(full_plan.selected.is_empty());
    assert_eq!(snapshot.running, full_fleet);

    snapshot.running = (0..99)
        .map(|index| planner_drift_worker(index, ModelTier::Auto))
        .chain((0..4).map(|index| planner_drift_worker(index, ModelTier::SolLow)))
        .collect();
    snapshot.reservations = vec![ReservationRecord {
        reservation_id: "stale-sol-reservation".to_owned(),
        owner_id: OwnerId::new("owner-stale-sol"),
        reserved_slots: 1,
        model_tier: ModelTier::SolLow,
        resources: ResourceCharge::ZERO,
    }];
    let stale_reservation = snapshot.reservations.clone();
    snapshot.backlog = (0..99)
        .map(|index| {
            planner_drift_work(
                &format!("auto-ramp-{index}"),
                &format!("repo-auto-{index}"),
                WorkState::Ready,
                ModelTier::Auto,
            )
        })
        .chain([
            planner_drift_work(
                "sol-ramp-a",
                "repo-sol-a",
                WorkState::Ready,
                ModelTier::SolLow,
            ),
            planner_drift_work(
                "sol-ramp-b",
                "repo-sol-b",
                WorkState::Ready,
                ModelTier::SolLow,
            ),
            planner_drift_work(
                "blocked-sol",
                "repo-sol-c",
                WorkState::Blocked,
                ModelTier::SolLow,
            ),
        ])
        .collect();
    let after_attrition = snapshot.running.clone();
    assert_eq!(
        after_attrition
            .iter()
            .filter(|worker| worker.model_tier == ModelTier::SolLow)
            .cloned()
            .collect::<Vec<_>>(),
        directors
    );
    assert_eq!(snapshot.running.len(), 103);
    assert_eq!(
        snapshot
            .running
            .iter()
            .filter(|worker| worker.model_tier == ModelTier::Auto)
            .count(),
        99
    );
    assert_eq!(
        snapshot
            .running
            .iter()
            .filter(|worker| worker.model_tier == ModelTier::SolLow)
            .count(),
        4
    );
    let Some(low_ratio_plan) = planner_drift_build(&snapshot, &policy) else {
        assert!(false, "stale reservation remains accounted");
        return;
    };
    assert_eq!(low_ratio_plan.selected.len(), 99);
    assert!(
        low_ratio_plan
            .selected
            .iter()
            .all(|allocation| allocation.model_tier == ModelTier::Auto)
    );
    assert_eq!(
        decision_for(&low_ratio_plan, "auto-ramp-0"),
        Some(&DecisionResult::Selected)
    );
    assert_eq!(low_ratio_plan.available_slots, 197);
    assert_eq!(snapshot.reservations, stale_reservation);
    assert_eq!(
        decision_for(&low_ratio_plan, "sol-ramp-a"),
        Some(&DecisionResult::Blocked(BlockReason::SolLowRatio))
    );
    assert_eq!(
        decision_for(&low_ratio_plan, "sol-ramp-b"),
        Some(&DecisionResult::Blocked(BlockReason::SolLowRatio))
    );
    assert_eq!(
        decision_for(&low_ratio_plan, "blocked-sol"),
        Some(&DecisionResult::Blocked(BlockReason::NotReady))
    );
    assert_eq!(snapshot.running, after_attrition);
    assert_eq!(snapshot.reservations, stale_reservation);

    snapshot.running = (0..198)
        .map(|index| planner_drift_worker(index, ModelTier::Auto))
        .chain((0..4).map(|index| planner_drift_worker(index, ModelTier::SolLow)))
        .collect();
    snapshot
        .backlog
        .retain(|item| item.model_tier == ModelTier::SolLow);
    assert_eq!(snapshot.running.len(), 202);
    let grown_fleet = snapshot.running.clone();
    let Some(ramped_plan) = planner_drift_build(&snapshot, &policy) else {
        assert!(false, "observed Auto growth raises ratio ceiling");
        return;
    };
    assert_eq!(ramped_plan.selected.len(), 2);
    assert!(
        ramped_plan
            .selected
            .iter()
            .all(|allocation| allocation.model_tier == ModelTier::SolLow)
    );
    assert_eq!(
        ramped_plan
            .selected
            .iter()
            .map(|allocation| allocation.work_id.as_str())
            .collect::<Vec<_>>(),
        vec!["sol-ramp-a", "sol-ramp-b"]
    );
    assert_eq!(
        decision_for(&ramped_plan, "sol-ramp-b"),
        Some(&DecisionResult::Selected)
    );
    assert_eq!(
        decision_for(&ramped_plan, "blocked-sol"),
        Some(&DecisionResult::Blocked(BlockReason::NotReady))
    );
    assert_eq!(ramped_plan.available_slots, 195);
    assert_eq!(snapshot.running, grown_fleet);
    assert_eq!(
        grown_fleet
            .iter()
            .filter(|worker| worker.model_tier == ModelTier::SolLow)
            .cloned()
            .collect::<Vec<_>>(),
        directors
    );
    assert_eq!(snapshot.reservations, stale_reservation);

    snapshot.reservations.clear();
    let Some(cleared_stale_reservation) = planner_drift_build(&snapshot, &policy) else {
        assert!(
            false,
            "caller-cleared stale reservation frees its ratio place"
        );
        return;
    };
    assert_eq!(cleared_stale_reservation.selected.len(), 2);
    assert_eq!(
        cleared_stale_reservation
            .selected
            .iter()
            .map(|allocation| allocation.work_id.as_str())
            .collect::<Vec<_>>(),
        vec!["sol-ramp-a", "sol-ramp-b"]
    );
    assert!(
        cleared_stale_reservation
            .selected
            .iter()
            .all(|allocation| allocation.model_tier == ModelTier::SolLow)
    );
    assert_eq!(
        decision_for(&cleared_stale_reservation, "blocked-sol"),
        Some(&DecisionResult::Blocked(BlockReason::NotReady))
    );
    assert_eq!(cleared_stale_reservation.available_slots, 196);
}
