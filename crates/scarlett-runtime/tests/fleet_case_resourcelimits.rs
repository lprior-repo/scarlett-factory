use std::time::{Duration, Instant};

use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetError, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier,
    OwnerId, RepoId, ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkerRecord,
};
use scarlett_runtime::fleet_pressure::{
    PressureConfig, PressureError, PressureMonitor, PressureStatus,
};
use tempfile::tempdir;

fn monitor(
    checkout: impl Into<std::path::PathBuf>,
    low_disk_bytes: u64,
    low_memory_bytes: u64,
    sample_interval: Duration,
    max_age: Duration,
) -> Result<PressureMonitor, PressureError> {
    PressureMonitor::new(PressureConfig::new(
        checkout,
        low_disk_bytes,
        low_memory_bytes,
        sample_interval,
        max_age,
    )?)
}

fn work(id: &str, resources: ResourceCharge) -> WorkItem {
    WorkItem::new(
        WorkId::new(id),
        OwnerId::new(format!("owner-{id}")),
        RepoId::new("repo"),
        Role::new("implementer"),
        Timestamp::from_millis(1),
        resources,
        ModelTier::Auto,
    )
}

#[test]
fn live_host_pressure_budget_is_the_fleet_planners_hard_resource_limit()
-> Result<(), Box<dyn std::error::Error>> {
    let checkout = tempdir()?;
    let monitor = monitor(
        checkout.path(),
        0,
        0,
        Duration::from_secs(1),
        Duration::from_secs(2),
    )?;
    let pressure = monitor.admit(Instant::now())?;
    assert_eq!(pressure.status, PressureStatus::Ready);
    let fleet_budget = ResourceBudget {
        builds: pressure.budget.builds.min(1),
        gpu_slots: pressure.budget.gpu_slots.min(1),
        memory_bytes: pressure.budget.memory_bytes.min(1024 * 1024),
        disk_bytes: pressure.budget.disk_bytes.min(1024 * 1024),
    };
    let policy = FleetPolicy::new(3, 99, fleet_budget)?;
    let exact = ResourceCharge {
        builds: fleet_budget.builds,
        gpu_slots: fleet_budget.gpu_slots,
        memory_bytes: fleet_budget.memory_bytes,
        disk_bytes: fleet_budget.disk_bytes,
    };
    let mut snapshot = FleetSnapshot::new();
    let overages = [
        (
            "build-over",
            ResourceCharge {
                builds: fleet_budget.builds.saturating_add(1),
                ..exact
            },
        ),
        (
            "gpu-over",
            ResourceCharge {
                gpu_slots: fleet_budget.gpu_slots.saturating_add(1),
                ..exact
            },
        ),
        (
            "memory-over",
            ResourceCharge {
                memory_bytes: fleet_budget.memory_bytes.saturating_add(1),
                ..exact
            },
        ),
        (
            "disk-over",
            ResourceCharge {
                disk_bytes: fleet_budget.disk_bytes.saturating_add(1),
                ..exact
            },
        ),
    ];
    for (over_id, overcharge) in overages {
        let mut snapshot = FleetSnapshot::new();
        snapshot.backlog = vec![work("exact-fit", exact), work(over_id, overcharge)];
        let plan = FleetPlan::build(&snapshot, &policy)?;
        assert_eq!(plan.selected.len(), 1, "overage case {over_id}");
        assert_eq!(
            plan.selected[0].work_id.as_str(),
            "exact-fit",
            "overage case {over_id}"
        );
        assert!(
            plan.decisions.iter().any(|decision| {
                decision.work_id.as_str() == over_id
                    && decision.result == DecisionResult::Blocked(BlockReason::ResourceBudget)
            }),
            "overage case {over_id}"
        );
    }

    snapshot.backlog.clear();
    snapshot.running = ["running-a", "running-b"]
        .into_iter()
        .enumerate()
        .map(|(index, worker_id)| WorkerRecord {
            worker_id: worker_id.to_owned(),
            owner_id: OwnerId::new(format!("running-owner-{index}")),
            repo_id: RepoId::new("repo"),
            role: Role::new("implementer"),
            model_tier: ModelTier::Auto,
            resources: ResourceCharge {
                builds: u16::MAX,
                gpu_slots: 0,
                memory_bytes: 0,
                disk_bytes: 0,
            },
        })
        .collect();
    assert_eq!(
        FleetPlan::build(&snapshot, &policy),
        Err(FleetError::AccountingOverflow)
    );
    Ok(())
}

#[test]
fn zero_residual_host_resources_reject_admission_and_cannot_authorize_work()
-> Result<(), Box<dyn std::error::Error>> {
    let checkout = tempdir()?;
    let monitor = monitor(
        checkout.path(),
        u64::MAX,
        u64::MAX,
        Duration::from_secs(1),
        Duration::from_secs(2),
    )?;
    let snapshot = monitor.snapshot(Instant::now());
    assert!(matches!(
        snapshot.status,
        PressureStatus::BelowDiskWatermark | PressureStatus::BelowMemoryWatermark
    ));
    assert_eq!(snapshot.budget.memory_bytes, 0);
    assert_eq!(snapshot.budget.disk_bytes, 0);
    assert_eq!(
        monitor.admit(Instant::now()),
        Err(PressureError::BelowWatermark)
    );
    Ok(())
}

#[test]
fn stale_pressure_sample_is_rejected_even_when_its_cached_budget_was_ready()
-> Result<(), Box<dyn std::error::Error>> {
    let checkout = tempdir()?;
    let monitor = monitor(
        checkout.path(),
        0,
        0,
        Duration::from_secs(1),
        Duration::from_secs(2),
    )?;
    let sampled_at = Instant::now();
    assert_eq!(monitor.admit(sampled_at)?.status, PressureStatus::Ready);
    assert_eq!(
        monitor.admit(sampled_at - Duration::from_nanos(1)),
        Err(PressureError::Stale)
    );
    Ok(())
}

#[test]
fn unavailable_host_signal_fails_closed_with_zero_budget() -> Result<(), Box<dyn std::error::Error>>
{
    let checkout = tempdir()?;
    let missing_checkout = checkout.path().join("does-not-exist");
    let monitor = monitor(
        missing_checkout,
        0,
        0,
        Duration::from_secs(1),
        Duration::from_secs(2),
    )?;
    let snapshot = monitor.snapshot(Instant::now());
    assert!(matches!(snapshot.status, PressureStatus::Unavailable(_)));
    assert_eq!(snapshot.available_disk_bytes, None);
    assert_eq!(snapshot.available_memory_bytes, None);
    assert_eq!(snapshot.budget.builds, 0);
    assert_eq!(snapshot.budget.gpu_slots, 0);
    assert_eq!(snapshot.budget.memory_bytes, 0);
    assert_eq!(snapshot.budget.disk_bytes, 0);
    assert!(matches!(
        monitor.admit(Instant::now()),
        Err(PressureError::Unavailable(_))
    ));
    let policy = FleetPolicy::new(1, 99, snapshot.budget)?;
    let mut fleet = FleetSnapshot::new();
    fleet.backlog.push(work(
        "cannot-launch",
        ResourceCharge {
            builds: 1,
            gpu_slots: 1,
            memory_bytes: 1,
            disk_bytes: 1,
        },
    ));
    let plan = FleetPlan::build(&fleet, &policy)?;
    assert!(plan.selected.is_empty());
    assert_eq!(
        plan.decisions[0].result,
        DecisionResult::Blocked(BlockReason::ResourceBudget)
    );
    Ok(())
}
