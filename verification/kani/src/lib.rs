#[cfg(kani)]
#[path = "../../../crates/scarlett-core/src/guards.rs"]
mod guards;

#[cfg(kani)]
#[path = "fleet.rs"]
mod fleet;

// The dispatch contracts, included by path from scarlett-core under the
// module path they use there (`crate::contracts::...`). Paths inside this
// inline module resolve from `src/contracts/`.
#[cfg(kani)]
#[allow(dead_code, unused_imports)]
mod contracts {
    #[path = "../../../../crates/scarlett-core/src/contracts/factory_dispatch_errors.rs"]
    pub mod factory_dispatch_errors;
    #[path = "../../../../crates/scarlett-core/src/contracts/factory_dispatch_policy.rs"]
    pub mod factory_dispatch_policy;
    #[path = "../../../../crates/scarlett-core/src/contracts/factory_dispatch_cycle.rs"]
    pub mod factory_dispatch_cycle;
}

#[cfg(kani)]
#[path = "dispatch_proofs.rs"]
mod dispatch_proofs;

#[cfg(kani)]
mod proofs {
    use super::fleet::{
        BlockReason, DecisionResult, FleetError, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier,
        OwnerId, RepoId, ReservationRecord, ResourceBudget, ResourceCharge, Role, Timestamp,
        WorkId, WorkItem, WorkerRecord,
    };
    use super::guards;

    fn policy(global_cap: u16, sol_low_auto_ratio: u16) -> FleetPolicy {
        FleetPolicy {
            global_cap,
            sol_low_auto_ratio,
            budgets: ResourceBudget::UNLIMITED,
        }
    }

    fn capped_policy(global_cap: u16) -> FleetPolicy {
        policy(global_cap, 99)
    }

    fn work(tier: ModelTier) -> WorkItem {
        WorkItem::new(
            WorkId::new("work"),
            OwnerId::new("work-owner"),
            RepoId::new("repo"),
            Role::new("role"),
            Timestamp::from_millis(0),
            ResourceCharge::ZERO,
            tier,
        )
    }

    fn workers(count: u16, tier: ModelTier) -> Vec<WorkerRecord> {
        (0..count)
            .map(|index| WorkerRecord {
                worker_id: format!("worker-{index}"),
                owner_id: OwnerId::new(format!("worker-owner-{index}")),
                repo_id: RepoId::new("repo"),
                role: Role::new("role"),
                model_tier: tier,
                resources: ResourceCharge::ZERO,
            })
            .collect()
    }

    fn reservation(slots: u16, tier: ModelTier) -> Vec<ReservationRecord> {
        vec![ReservationRecord {
            reservation_id: "reservation".to_owned(),
            owner_id: OwnerId::new("reservation-owner"),
            reserved_slots: slots,
            model_tier: tier,
            resources: ResourceCharge::ZERO,
        }]
    }

    fn plan(snapshot: &FleetSnapshot, policy: &FleetPolicy) -> FleetPlan {
        FleetPlan::build(snapshot, policy)
            .unwrap_or_else(|_| panic!("planner rejected a valid policy and snapshot"))
    }

    #[kani::proof]
    fn sol_low_trial_ratio_uses_only_running_auto_at_19_20_boundary() {
        let policy = policy(400, 20);
        let running_auto: u32 = kani::any();
        let active_sol_low: u32 = kani::any();

        let allowed = policy.allows_sol_low(running_auto, active_sol_low);
        let reserved_guard =
            policy.allows_sol_low_with_reservations(running_auto, 0, active_sol_low);
        let running_guard =
            policy.allows_sol_low_with_reservations(running_auto, active_sol_low, 0);
        assert_eq!(policy.sol_low_capacity(running_auto), running_auto / 20);
        assert_eq!(allowed, active_sol_low < running_auto / 20);
        assert_eq!(reserved_guard, allowed);
        assert_eq!(running_guard, allowed);
        if running_auto == 19 {
            assert!(!allowed);
            assert!(!reserved_guard);
            assert!(!running_guard);
        }
        if running_auto == 20 && active_sol_low == 0 {
            assert!(allowed);
            assert!(reserved_guard);
            assert!(running_guard);
        }
        if running_auto == 20 && active_sol_low == 1 {
            assert!(!allowed);
            assert!(!reserved_guard);
            assert!(!running_guard);
        }
        kani::cover!(
            running_auto == 19 && active_sol_low == 0,
            "19 Auto and zero active SolLow input is reachable"
        );
        kani::cover!(
            running_auto == 20 && active_sol_low == 0,
            "20 running Auto admits the first SolLow worker"
        );
        kani::cover!(
            running_auto == 20 && active_sol_low == 1,
            "20 Auto and one active SolLow input is reachable"
        );
    }

    #[kani::proof]
    fn sol_low_default_ratio_uses_only_running_auto_at_98_99_boundary() {
        let policy = policy(400, 99);
        let running_auto: u32 = kani::any();
        let active_sol_low: u32 = kani::any();

        let allowed = policy.allows_sol_low(running_auto, active_sol_low);
        let reserved_guard =
            policy.allows_sol_low_with_reservations(running_auto, 0, active_sol_low);
        let running_guard =
            policy.allows_sol_low_with_reservations(running_auto, active_sol_low, 0);
        assert_eq!(policy.sol_low_capacity(running_auto), running_auto / 99);
        assert_eq!(reserved_guard, allowed);
        assert_eq!(running_guard, allowed);
        assert_eq!(allowed, active_sol_low < running_auto / 99);
        if running_auto == 98 {
            assert!(!allowed);
            assert!(!reserved_guard);
            assert!(!running_guard);
        }
        if running_auto == 99 && active_sol_low == 0 {
            assert!(allowed);
            assert!(reserved_guard);
            assert!(running_guard);
        }
        if running_auto == 99 && active_sol_low == 1 {
            assert!(!allowed);
            assert!(!reserved_guard);
            assert!(!running_guard);
        }
        kani::cover!(
            running_auto == 98 && active_sol_low == 0,
            "98 Auto and zero active SolLow input is reachable"
        );
        kani::cover!(
            running_auto == 99 && active_sol_low == 0,
            "99 running Auto admits the first SolLow worker"
        );
        kani::cover!(
            running_auto == 99 && active_sol_low == 1,
            "99 Auto and one active SolLow input is reachable"
        );
    }

    #[kani::proof]
    fn sol_low_reservation_overflow_rejects_without_wrapping() {
        let policy = policy(400, 20);
        let running_auto: u32 = kani::any();
        let running_sol_low: u32 = kani::any();
        let reserved_sol_low: u32 = kani::any();
        let allowed = policy.allows_sol_low_with_reservations(
            running_auto,
            running_sol_low,
            reserved_sol_low,
        );

        if running_sol_low.checked_add(reserved_sol_low).is_none() {
            assert!(!allowed);
        } else {
            assert_eq!(
                allowed,
                running_sol_low + reserved_sol_low < running_auto / 20
            );
        }
        kani::cover!(
            running_sol_low == u32::MAX && reserved_sol_low == 1,
            "reservation count sum overflow is reachable and rejected"
        );
        kani::cover!(
            running_sol_low == u32::MAX && reserved_sol_low == 0,
            "maximum non-overflow active count is reachable"
        );
    }

    #[kani::proof]
    fn sol_low_trial_running_and_reserved_workers_obey_19_20_boundary() {
        let policy = policy(400, 20);
        assert!(!policy.allows_sol_low_with_reservations(19, 0, 0));
        assert!(policy.allows_sol_low_with_reservations(20, 0, 0));
        assert!(!policy.allows_sol_low_with_reservations(20, 1, 0));
        assert!(!policy.allows_sol_low_with_reservations(20, 0, 1));
        kani::cover!(
            policy.allows_sol_low_with_reservations(20, 0, 0),
            "20 running Auto admits the first SolLow worker"
        );
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn sol_low_planner_capacity_exhaustion_is_exactly_one_worker() {
        let sol_low_policy = policy(400, 20);
        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(20, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::SolLow)];
        assert_eq!(plan_for(&snapshot, &sol_low_policy).selected.len(), 1);

        snapshot.running = workers(19, ModelTier::Auto);
        let plan_result = plan(&snapshot, &sol_low_policy);
        assert!(plan_result.selected.is_empty());
        assert!(plan_result.decisions.iter().any(|decision| {
            decision.result == DecisionResult::Blocked(BlockReason::SolLowRatio)
        }));

        let auto_policy = capped_policy(400);
        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(1, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::Auto)];
        let positive_plan = plan_for(&snapshot, &auto_policy);
        assert_eq!(positive_plan.selected.len(), 1);
        assert_eq!(positive_plan.selected[0].model_tier, ModelTier::Auto);

        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(1, ModelTier::Auto);
        snapshot.reservations = reservation(1, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::Auto)];
        let exhausted_policy = capped_policy(2);
        let plan_result = plan(&snapshot, &exhausted_policy);
        assert!(plan_result.selected.is_empty());
        assert!(
            plan_result.decisions.iter().any(|decision| {
                decision.result == DecisionResult::Blocked(BlockReason::Capacity)
            })
        );
    }

    #[kani::proof]
    #[kani::unwind(64)]
    fn planner_rejects_over_capacity_snapshot() {
        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(2, ModelTier::Auto);
        let capped = capped_policy(1);
        assert!(matches!(
            FleetPlan::build(&snapshot, &capped),
            Err(FleetError::OverCapacity { used: 2, cap: 1 })
        ));
    }

    #[kani::proof]
    fn planner_rejects_invalid_global_capacity() {
        let snapshot = FleetSnapshot::new();
        let invalid_policy = FleetPolicy {
            global_cap: 0,
            sol_low_auto_ratio: 20,
            budgets: ResourceBudget::UNLIMITED,
        };

        assert!(matches!(
            FleetPlan::build(&snapshot, &invalid_policy),
            Err(FleetError::InvalidGlobalCap(0))
        ));
    }

    #[kani::proof]
    #[kani::unwind(12)]
    fn planner_selects_sol_low_only_with_running_auto_and_respects_reservations() {
        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(20, ModelTier::Auto);
        snapshot.reservations = reservation(1, ModelTier::SolLow);
        snapshot.backlog = vec![work(ModelTier::SolLow)];
        let trial = policy(400, 20);
        let plan_result = plan(&snapshot, &trial);
        assert!(plan_result.selected.is_empty());
        assert!(plan_result.decisions.iter().any(|decision| {
            decision.result == DecisionResult::Blocked(BlockReason::SolLowRatio)
        }));

        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(19, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::SolLow)];
        let plan_result = plan(&snapshot, &trial);
        assert!(plan_result.selected.is_empty());
        assert!(plan_result.decisions.iter().any(|decision| {
            decision.result == DecisionResult::Blocked(BlockReason::SolLowRatio)
        }));

        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(20, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::SolLow)];
        let plan = plan_for(&snapshot, &trial);
        assert_eq!(plan.selected.len(), 1);
        assert_eq!(plan.selected[0].model_tier, ModelTier::SolLow);
    }

    #[kani::proof]
    #[kani::unwind(8)]
    fn planner_default_sol_low_boundary_uses_running_auto_only() {
        let default_policy = policy(400, 99);
        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(98, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::SolLow)];
        assert!(plan_for(&snapshot, &default_policy).selected.is_empty());

        let mut snapshot = FleetSnapshot::new();
        snapshot.running = workers(99, ModelTier::Auto);
        snapshot.backlog = vec![work(ModelTier::SolLow)];
        assert_eq!(plan_for(&snapshot, &default_policy).selected.len(), 1);
    }

    #[kani::proof]
    fn sol_low_default_running_and_reserved_workers_obey_98_99_boundary() {
        let policy = policy(400, 99);
        assert!(!policy.allows_sol_low_with_reservations(98, 0, 0));
        assert!(policy.allows_sol_low_with_reservations(99, 0, 0));
        assert!(!policy.allows_sol_low_with_reservations(99, 1, 0));
        assert!(!policy.allows_sol_low_with_reservations(99, 0, 1));
        kani::cover!(
            policy.allows_sol_low_with_reservations(99, 0, 0),
            "99 running Auto admits the first SolLow worker"
        );
    }

    #[kani::proof]
    fn sol_low_trial_policy_constructor_rejects_ratios_21_through_98() {
        let ratio: u16 = kani::any();
        kani::assume((21..=98).contains(&ratio));
        kani::cover!(ratio == 21, "first unsupported ratio is reachable");
        kani::cover!(ratio == 98, "last unsupported ratio is reachable");
        assert!(FleetPolicy::new(400, ratio, ResourceBudget::UNLIMITED).is_err());
    }

    #[kani::proof]
    fn sol_low_default_policy_constructor_accepts_all_supported_ratios() {
        let ratio: u16 = kani::any();
        kani::assume(ratio >= 99);
        kani::cover!(ratio == 99, "minimum default ratio is reachable");
        assert!(FleetPolicy::new(400, ratio, ResourceBudget::UNLIMITED).is_ok());
    }

    #[kani::proof]
    fn sol_low_ratio_counts_running_and_reserved_denominator_but_not_reserved_auto() {
        let policy = policy(400, 20);
        let running_auto: u32 = kani::any();
        let running_sol_low: u32 = kani::any();
        let reserved_sol_low: u32 = kani::any();

        let allowed = policy.allows_sol_low_with_reservations(
            running_auto,
            running_sol_low,
            reserved_sol_low,
        );
        assert_eq!(
            allowed,
            running_sol_low
                .checked_add(reserved_sol_low)
                .is_some_and(|active| active < running_auto / 20)
        );
        if running_auto == 40 && running_sol_low == 1 && reserved_sol_low == 0 {
            assert!(allowed);
        }
        if running_auto == 40 && running_sol_low == 0 && reserved_sol_low == 2 {
            assert!(!allowed);
        }
        if running_auto == 20 && running_sol_low == 0 && reserved_sol_low == 1 {
            assert!(!allowed);
        }
        kani::cover!(
            running_auto == 20 && running_sol_low == 0 && reserved_sol_low == 0,
            "20 running Auto and no active SolLow admit the first SolLow selection"
        );
        kani::cover!(
            running_auto == 40 && running_sol_low == 1 && reserved_sol_low == 0,
            "running SolLow count one with no SolLow reservations is reachable"
        );
        kani::cover!(
            running_auto == 40 && running_sol_low == 0 && reserved_sol_low == 1,
            "one reserved SolLow with no running SolLow is reachable"
        );
        kani::cover!(
            running_auto == 40 && running_sol_low == 0 && reserved_sol_low == 2,
            "40 running Auto and two reserved SolLow exhaust the ratio capacity"
        );
        kani::cover!(
            running_auto == 20 && running_sol_low == 0 && reserved_sol_low == 1,
            "20 running Auto and one reserved SolLow are reachable"
        );
        kani::cover!(
            running_sol_low > u32::MAX - reserved_sol_low,
            "overflowing active SolLow sum rejects safely"
        );
    }

    #[kani::proof]
    fn resource_multiplication_checks_all_dimensions_for_overflow() {
        let charge = ResourceCharge {
            builds: kani::any(),
            gpu_slots: kani::any(),
            memory_bytes: kani::any(),
            disk_bytes: kani::any(),
        };
        let multiplier: u16 = kani::any();

        match charge.checked_mul(multiplier) {
            Some(product) => {
                assert_eq!(product.builds, charge.builds * multiplier);
                assert_eq!(product.gpu_slots, charge.gpu_slots * multiplier);
                assert_eq!(
                    product.memory_bytes,
                    charge.memory_bytes * u64::from(multiplier)
                );
                assert_eq!(
                    product.disk_bytes,
                    charge.disk_bytes * u64::from(multiplier)
                );
                kani::cover!(
                    multiplier == 0,
                    "zero-slot resource multiplication is reachable"
                );
            }
            None => {
                assert!(
                    charge.builds.checked_mul(multiplier).is_none()
                        || charge.gpu_slots.checked_mul(multiplier).is_none()
                        || charge
                            .memory_bytes
                            .checked_mul(u64::from(multiplier))
                            .is_none()
                        || charge
                            .disk_bytes
                            .checked_mul(u64::from(multiplier))
                            .is_none()
                );
                kani::cover!(
                    charge.builds.checked_mul(multiplier).is_none(),
                    "build-count multiplication overflow rejected"
                );
                kani::cover!(
                    charge.gpu_slots.checked_mul(multiplier).is_none(),
                    "GPU-slot multiplication overflow rejected"
                );
                kani::cover!(
                    charge
                        .memory_bytes
                        .checked_mul(u64::from(multiplier))
                        .is_none(),
                    "memory-byte multiplication overflow rejected"
                );
                kani::cover!(
                    charge
                        .disk_bytes
                        .checked_mul(u64::from(multiplier))
                        .is_none(),
                    "disk-byte multiplication overflow rejected"
                );
            }
        }
    }

    #[kani::proof]
    fn resource_addition_checks_all_dimensions_for_overflow() {
        let left = ResourceCharge {
            builds: kani::any(),
            gpu_slots: kani::any(),
            memory_bytes: kani::any(),
            disk_bytes: kani::any(),
        };
        let right = ResourceCharge {
            builds: kani::any(),
            gpu_slots: kani::any(),
            memory_bytes: kani::any(),
            disk_bytes: kani::any(),
        };
        let result = left.checked_add(right);

        match result {
            Some(sum) => {
                assert_eq!(sum.builds, left.builds + right.builds);
                assert_eq!(sum.gpu_slots, left.gpu_slots + right.gpu_slots);
                assert_eq!(sum.memory_bytes, left.memory_bytes + right.memory_bytes);
                assert_eq!(sum.disk_bytes, left.disk_bytes + right.disk_bytes);
                kani::cover!(
                    left.builds == 0 && right.builds == 0,
                    "non-overflow resource addition is reachable"
                );
            }
            None => {
                assert!(
                    left.builds > u16::MAX - right.builds
                        || left.gpu_slots > u16::MAX - right.gpu_slots
                        || left.memory_bytes > u64::MAX - right.memory_bytes
                        || left.disk_bytes > u64::MAX - right.disk_bytes
                );
                kani::cover!(
                    left.builds > u16::MAX - right.builds,
                    "build-count overflow rejected"
                );
                kani::cover!(
                    left.gpu_slots > u16::MAX - right.gpu_slots,
                    "GPU-slot overflow rejected"
                );
                kani::cover!(
                    left.memory_bytes > u64::MAX - right.memory_bytes,
                    "memory-byte overflow rejected"
                );
                kani::cover!(
                    left.disk_bytes > u64::MAX - right.disk_bytes,
                    "disk-byte overflow rejected"
                );
            }
        }
    }

    #[kani::proof]
    fn global_capacity_remaining_is_bounded_and_rejects_exhaustion_overflow() {
        let cap: u16 = kani::any();
        kani::assume((1..=400).contains(&cap));
        kani::cover!(cap == 1, "minimum valid global cap is reachable");
        kani::cover!(cap == 400, "maximum valid global cap is reachable");
        let active_slots: u32 = kani::any();
        let policy = policy(cap, 99);

        match policy.remaining_capacity(active_slots) {
            Ok(remaining) => {
                assert!(active_slots <= u32::from(cap));
                assert_eq!(u32::from(remaining), u32::from(cap) - active_slots);
                kani::cover!(active_slots == 0, "empty capacity is reachable");
                kani::cover!(
                    active_slots == u32::from(cap),
                    "fully exhausted capacity is reachable and returns zero"
                );
            }
            Err(FleetError::OverCapacity {
                used,
                cap: reported_cap,
            }) => {
                assert!(active_slots > u32::from(cap));
                assert_eq!(used, active_slots);
                assert_eq!(reported_cap, cap);
                kani::cover!(
                    active_slots == u32::from(cap) + 1,
                    "one-above-capacity is rejected"
                );
            }
            Err(_) => assert!(false),
        }
    }

    #[kani::proof]
    fn credit_guard_enforces_all_boundaries() {
        let remaining: u32 = kani::any();
        let cost: u32 = kani::any();
        let available: u32 = kani::any();
        let eligible = guards::eligible(remaining, cost, available);

        assert_eq!(eligible, remaining == 0 && cost > 0 && cost <= available);
        kani::cover!(
            eligible,
            "positive affordable credit with no remaining work"
        );
        kani::cover!(remaining != 0, "work remains");
        kani::cover!(cost == 0, "zero-cost claim rejected");
        kani::cover!(cost > available, "insufficient credits rejected");
        kani::cover!(
            available == 0 && cost > 0 && remaining == 0,
            "exhausted credits reject otherwise-ready work"
        );
        kani::cover!(
            cost == available && cost > 0 && remaining == 0,
            "exact credit boundary accepted"
        );
    }

    #[kani::proof]
    fn generation_increment_rolls_over_without_wrapping() {
        let previous: u64 = kani::any();

        match guards::next_generation(previous) {
            Some(next) => {
                assert!(previous < u64::MAX);
                assert_eq!(next, previous + 1);
                assert!(next > previous);
                kani::cover!(previous == 0, "first generation is reachable");
            }
            None => {
                assert_eq!(previous, u64::MAX);
                kani::cover!(previous == u64::MAX, "generation exhaustion is reachable");
            }
        }
    }

    #[kani::proof]
    fn stale_generation_is_rejected() {
        let expected: u64 = kani::any();
        let supplied: u64 = kani::any();

        let is_current = guards::current(expected, supplied);
        assert_eq!(is_current, expected > 0 && expected == supplied);
        kani::cover!(
            expected == 0 && supplied == 0,
            "zero generation is rejected even when the supplied value matches"
        );
        kani::cover!(
            expected > 0 && supplied == expected,
            "matching positive generation is accepted"
        );
        kani::cover!(
            expected > 0 && supplied != expected,
            "positive current fence rejects a stale completion"
        );
        if expected > 0 && supplied != expected {
            assert!(!is_current);
            assert!(!guards::publish(expected, supplied, true, true));
        }
    }

    #[kani::proof]
    fn publication_requires_current_verified_matching_artifact() {
        let expected: u64 = kani::any();
        let supplied: u64 = kani::any();
        let verified: bool = kani::any();
        let same_tree: bool = kani::any();

        let published = guards::publish(expected, supplied, verified, same_tree);
        assert_eq!(
            published,
            expected > 0 && expected == supplied && verified && same_tree
        );
        if !verified {
            assert!(!published);
        }
        if !same_tree {
            assert!(!published);
        }
        kani::cover!(
            published,
            "current independently verified matching artifact can publish"
        );
        kani::cover!(
            expected > 0 && expected == supplied && !verified && same_tree,
            "verification failure blocks otherwise-current artifact"
        );
        kani::cover!(
            expected > 0 && expected == supplied && verified && !same_tree,
            "tree mismatch blocks otherwise-verified artifact"
        );
    }

    /// A bounded consumer trace: lease, lose/expire the attempt, refund its
    /// credit, re-lease under a new fence, reject the old result, then publish
    /// only the verified result from the recovered attempt.
    #[kani::proof]
    fn recovery_refunds_credit_and_fences_the_old_attempt() {
        let starting_generation: u64 = kani::any();
        // Two successful increments are the actual precondition for this trace.
        kani::assume(starting_generation <= u64::MAX - 2);
        kani::cover!(starting_generation == 0, "recovery from initial generation");
        kani::cover!(
            starting_generation == u64::MAX - 2,
            "recovery at the last generation with two increments available"
        );

        let mut available = 1u32;
        assert!(guards::eligible(0, 1, available));
        let first_generation = guards::next_generation(starting_generation)
            .expect("assumption leaves first increment available");
        available -= 1;
        assert_eq!(available, 0);
        assert!(!guards::eligible(0, 1, available));

        // The failed or expired attempt returns its reserved unit of credit.
        available += 1;
        assert_eq!(available, 1);
        let recovered_generation = guards::next_generation(first_generation)
            .expect("assumption leaves recovery increment available");
        assert!(recovered_generation > first_generation);
        assert!(guards::eligible(0, 1, available));

        // A late result from the expired attempt cannot publish after recovery.
        assert!(!guards::current(recovered_generation, first_generation));
        assert!(!guards::publish(
            recovered_generation,
            first_generation,
            true,
            true
        ));
        assert!(guards::publish(
            recovered_generation,
            recovered_generation,
            true,
            true
        ));
        kani::cover!(
            available == 1 && recovered_generation > first_generation,
            "recovery reclaims credit under a strictly newer fence"
        );
    }
}
