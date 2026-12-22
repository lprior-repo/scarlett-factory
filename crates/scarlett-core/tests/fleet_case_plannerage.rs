use scarlett_core::fleet::{
    FleetPlan, FleetPolicy, FleetSnapshot, IntakeState, ModelTier, OwnerId, RepairAction, RepoId,
    ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
};

fn policy() -> FleetPolicy {
    match FleetPolicy::new(1, 99, ResourceBudget::UNLIMITED) {
        Ok(policy) => policy,
        Err(error) => panic!("valid test policy rejected: {error}"),
    }
}

fn work(id: &str, repo: &str, age: u64) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(format!("owner-{id}")),
        RepoId::new(repo),
        Role::new("builder"),
        Timestamp::from_millis(age),
        ResourceCharge::ZERO,
        ModelTier::Auto,
    )
}

fn selected_id(plan: &FleetPlan) -> &str {
    assert_eq!(
        plan.selected.len(),
        1,
        "one slot should admit one work item"
    );
    match plan.selected.first() {
        Some(allocation) => allocation.work_id.as_str(),
        None => panic!("planner returned no allocation"),
    }
}

#[test]
fn repeated_plans_serve_an_eligible_minority_repo_through_skew_age_and_repairs() {
    let policy = policy();
    let mut snapshot = FleetSnapshot::new();
    snapshot.backlog = vec![
        work("major-oldest", "repo-a-majority", 1),
        work("major-middle", "repo-a-majority", 2),
        work("major-newest", "repo-a-majority", 3),
        work("minority-0", "repo-z-minority", 100),
    ];

    let mut schedule = Vec::new();
    let mut next_major = 0_u64;
    let mut next_minority = 1_u64;
    for cycle in 0..10_u64 {
        if cycle == 1 {
            snapshot.intake = IntakeState::Frozen {
                reason: "repair window".to_owned(),
                repairs: vec![RepairAction {
                    description: "restore intake after repair".to_owned(),
                }],
            };
            let cursor_before_repair = snapshot.repo_cursor.clone();
            let role_before_repair = snapshot.role_cursor.clone();
            for _ in 0..2 {
                let frozen = match FleetPlan::build(&snapshot, &policy) {
                    Ok(plan) => plan,
                    Err(error) => panic!("frozen planning failed: {error}"),
                };
                assert!(frozen.selected.is_empty());
                assert_eq!(frozen.repairs.len(), 1);
                assert_eq!(frozen.repairs[0].description, "restore intake after repair");
                assert_eq!(frozen.next_repo_cursor, cursor_before_repair);
                assert_eq!(frozen.next_role_cursor, role_before_repair);
            }
            snapshot.intake = IntakeState::Open;
        }

        let plan = match FleetPlan::build(&snapshot, &policy) {
            Ok(plan) => plan,
            Err(error) => panic!("planning failed at cycle {cycle}: {error}"),
        };
        let chosen = selected_id(&plan).to_owned();
        let mut permuted = snapshot.clone();
        permuted.backlog.reverse();
        let permuted_plan = match FleetPlan::build(&permuted, &policy) {
            Ok(plan) => plan,
            Err(error) => panic!("permuted planning failed at cycle {cycle}: {error}"),
        };
        assert_eq!(selected_id(&permuted_plan), chosen);
        schedule.push(chosen.clone());

        snapshot
            .backlog
            .retain(|item| item.work_id.as_str() != chosen);
        if chosen.starts_with("major-") || chosen.starts_with("major-stream-") {
            for _ in 0..2 {
                let id = format!("major-stream-{next_major}");
                snapshot
                    .backlog
                    .push(work(&id, "repo-a-majority", 1_000 + next_major));
                next_major += 1;
            }
        } else {
            let id = format!("minority-{next_minority}");
            snapshot
                .backlog
                .push(work(&id, "repo-z-minority", 1_000 + next_minority));
            next_minority += 1;
        }
        snapshot.repo_cursor = plan.next_repo_cursor;
        snapshot.role_cursor = plan.next_role_cursor;
    }

    let expected_schedule = [
        "major-oldest",
        "minority-0",
        "major-middle",
        "minority-1",
        "major-newest",
        "minority-2",
        "major-stream-0",
        "minority-3",
        "major-stream-1",
        "minority-4",
    ];
    assert!(schedule.iter().map(String::as_str).eq(expected_schedule));
}
