use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId,
    ReservationRecord, ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkerRecord,
};

fn widened_total(
    running: ResourceCharge,
    reserved: ResourceCharge,
    planned: ResourceCharge,
) -> [u128; 4] {
    [
        u128::from(running.builds) + u128::from(reserved.builds) + u128::from(planned.builds),
        u128::from(running.gpu_slots)
            + u128::from(reserved.gpu_slots)
            + u128::from(planned.gpu_slots),
        u128::from(running.memory_bytes)
            + u128::from(reserved.memory_bytes)
            + u128::from(planned.memory_bytes),
        u128::from(running.disk_bytes)
            + u128::from(reserved.disk_bytes)
            + u128::from(planned.disk_bytes),
    ]
}

fn within_budget(total: [u128; 4], budget: ResourceBudget) -> bool {
    total[0] <= u128::from(budget.builds)
        && total[1] <= u128::from(budget.gpu_slots)
        && total[2] <= u128::from(budget.memory_bytes)
        && total[3] <= u128::from(budget.disk_bytes)
}

#[test]
fn near_maximum_resource_boundaries_include_running_reservations_and_plans() {
    let maximum = ResourceCharge {
        builds: u16::MAX,
        gpu_slots: u16::MAX,
        memory_bytes: u64::MAX,
        disk_bytes: u64::MAX,
    };
    let running_charge = ResourceCharge {
        builds: u16::MAX - 3,
        gpu_slots: u16::MAX - 3,
        memory_bytes: u64::MAX - 3,
        disk_bytes: u64::MAX - 3,
    };
    let reserved_charge = ResourceCharge {
        builds: 1,
        gpu_slots: 1,
        memory_bytes: 1,
        disk_bytes: 1,
    };
    let policy = FleetPolicy {
        global_cap: 8,
        sol_low_auto_ratio: 99,
        budgets: ResourceBudget {
            builds: u16::MAX,
            gpu_slots: u16::MAX,
            memory_bytes: u64::MAX,
            disk_bytes: u64::MAX,
        },
    };

    for boundary in 0..=4 {
        let mut candidate_charge = ResourceCharge {
            builds: 2,
            gpu_slots: 2,
            memory_bytes: 2,
            disk_bytes: 2,
        };
        match boundary {
            1 => candidate_charge.builds += 1,
            2 => candidate_charge.gpu_slots += 1,
            3 => candidate_charge.memory_bytes += 1,
            4 => candidate_charge.disk_bytes += 1,
            _ => {}
        }
        let within = within_budget(
            widened_total(running_charge, reserved_charge, candidate_charge),
            policy.budgets,
        );

        let mut snapshot = FleetSnapshot::new();
        snapshot.running.push(WorkerRecord {
            worker_id: "running".to_owned(),
            owner_id: OwnerId::new("running-owner"),
            repo_id: RepoId::new("repo"),
            role: Role::new("builder"),
            model_tier: ModelTier::Auto,
            resources: running_charge,
        });
        snapshot.reservations.push(ReservationRecord {
            reservation_id: "reserved".to_owned(),
            owner_id: OwnerId::new("reserved-owner"),
            reserved_slots: 1,
            model_tier: ModelTier::Auto,
            resources: reserved_charge,
        });
        snapshot.backlog = vec![
            WorkItem::new(
                WorkId::new("candidate"),
                OwnerId::new("candidate-owner"),
                RepoId::new("repo"),
                Role::new("builder"),
                Timestamp::from_millis(1),
                candidate_charge,
                ModelTier::Auto,
            ),
            WorkItem::new(
                WorkId::new("fallback"),
                OwnerId::new("fallback-owner"),
                RepoId::new("repo"),
                Role::new("builder"),
                Timestamp::from_millis(2),
                ResourceCharge {
                    builds: 1,
                    gpu_slots: 1,
                    memory_bytes: 1,
                    disk_bytes: 1,
                },
                ModelTier::Auto,
            ),
        ];

        let result = FleetPlan::build(&snapshot, &policy);
        assert!(result.is_ok(), "valid boundary fixture failed: {result:?}");
        let Some(plan) = result.ok() else { continue };
        let selected_ids = plan
            .selected
            .iter()
            .map(|allocation| allocation.work_id.as_str().to_owned())
            .collect::<Vec<_>>();
        let expected_ids = if within {
            vec!["candidate".to_owned()]
        } else {
            vec!["fallback".to_owned()]
        };
        assert_eq!(selected_ids, expected_ids, "boundary case {boundary}");
        assert_eq!(
            plan.available_slots, 5,
            "rejected candidates must not consume slots in case {boundary}"
        );
        assert_eq!(
            plan.decisions
                .iter()
                .find(|decision| decision.work_id.as_str() == "candidate")
                .map(|decision| &decision.result),
            Some(&if within {
                DecisionResult::Selected
            } else {
                DecisionResult::Blocked(BlockReason::ResourceBudget)
            }),
            "candidate outcome in case {boundary}"
        );

        let exact_total = widened_total(
            running_charge,
            reserved_charge,
            ResourceCharge {
                builds: 2,
                gpu_slots: 2,
                memory_bytes: 2,
                disk_bytes: 2,
            },
        );
        if boundary == 0 {
            assert_eq!(
                exact_total,
                [
                    u128::from(maximum.builds),
                    u128::from(maximum.gpu_slots),
                    u128::from(maximum.memory_bytes),
                    u128::from(maximum.disk_bytes),
                ]
            );
        }
    }
}
