use std::collections::{BTreeMap, BTreeSet};

use scarlett_core::fleet::{
    FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId, ResourceBudget,
    ResourceCharge, Role, Timestamp, WorkId, WorkItem,
};

fn make_policy(cap: u16) -> FleetPolicy {
    match FleetPolicy::new(cap, 99, ResourceBudget::UNLIMITED) {
        Ok(policy) => policy,
        Err(error) => panic!("valid staffing policy rejected: {error}"),
    }
}

fn lane_work(id: String, owner: String, lane: &str, created_at: u64) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(owner),
        RepoId::new(format!("repo-{lane}")),
        Role::new(lane),
        Timestamp::from_millis(created_at),
        ResourceCharge::ZERO,
        ModelTier::Auto,
    )
}

fn build(snapshot: &FleetSnapshot, policy: &FleetPolicy) -> FleetPlan {
    match FleetPlan::build(snapshot, policy) {
        Ok(plan) => plan,
        Err(error) => panic!("valid staffing snapshot rejected: {error}"),
    }
}

#[test]
fn staffing_at_100_250_and_400_uses_only_real_lane_work() {
    for cap in [100, 250, 400] {
        let mut snapshot = FleetSnapshot::new();
        let mut source_lanes = BTreeMap::new();
        for index in 0..(u32::from(cap) + 10) {
            for lane in ["implementer", "reviewer"] {
                let id = format!("{lane}-{index}");
                source_lanes.insert(id.clone(), lane.to_owned());
                snapshot.backlog.push(lane_work(
                    id,
                    format!("owner-{lane}-{index}"),
                    lane,
                    u64::from(index),
                ));
            }
        }
        let plan = build(&snapshot, &make_policy(cap));

        assert_eq!(plan.selected.len(), usize::from(cap));
        let mut selected_ids = BTreeSet::new();
        let mut selected_owners = BTreeSet::new();
        for allocation in &plan.selected {
            assert!(selected_ids.insert(allocation.work_id.as_str().to_owned()));
            assert!(selected_owners.insert(allocation.owner_id.as_str().to_owned()));
            assert_eq!(allocation.model_tier, ModelTier::Auto);
            assert_eq!(allocation.resources, ResourceCharge::ZERO);
            assert_eq!(
                source_lanes
                    .get(allocation.work_id.as_str())
                    .map(String::as_str),
                Some(allocation.role.as_str())
            );
            assert!(matches!(
                allocation.role.as_str(),
                "implementer" | "reviewer"
            ));
        }
        assert_eq!(plan.available_slots, 0);
    }
}

#[test]
fn skewed_replenished_lanes_rotate_without_substituting_director_for_reviewer() {
    let policy = make_policy(1);
    let mut snapshot = FleetSnapshot::new();
    for (index, lane) in ["director", "implementer", "reviewer"]
        .into_iter()
        .enumerate()
    {
        snapshot.backlog.push(lane_work(
            format!("{lane}-initial"),
            format!("owner-{lane}-initial"),
            lane,
            index as u64,
        ));
    }
    let expected_roles = [
        "director",
        "implementer",
        "reviewer",
        "director",
        "implementer",
        "reviewer",
    ];

    for (cycle, expected_role) in (0_u64..).zip(expected_roles) {
        let plan = build(&snapshot, &policy);
        assert_eq!(plan.selected.len(), 1);
        let allocation = &plan.selected[0];
        assert_eq!(allocation.role.as_str(), expected_role);
        assert!(
            allocation
                .work_id
                .as_str()
                .starts_with(&format!("{expected_role}-"))
        );
        assert_eq!(allocation.repo_id.as_str(), format!("repo-{expected_role}"));

        let completed_id = allocation.work_id.clone();
        let completed_role = allocation.role.as_str().to_owned();
        snapshot.role_cursor = plan.next_role_cursor;
        snapshot.repo_cursor = plan.next_repo_cursor;
        snapshot.backlog.retain(|item| item.work_id != completed_id);
        snapshot.backlog.push(lane_work(
            format!("{completed_role}-replenished-{cycle}"),
            format!("owner-{completed_role}-replenished-{cycle}"),
            &completed_role,
            100 + cycle,
        ));
    }
}
