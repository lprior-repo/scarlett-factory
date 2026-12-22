#[cfg(kani)]
#[path = "../../../crates/scarlett-core/src/fleet/model.rs"]
mod model;
#[cfg(kani)]
#[path = "../../../crates/scarlett-core/src/fleet/planner.rs"]
mod planner;

#[cfg(kani)]
pub use model::{
    FleetError, FleetPolicy, FleetSnapshot, IntakeState, ModelTier, OwnerId, RepairAction, RepoId,
    ReservationRecord, ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkState, WorkerRecord,
};
#[cfg(kani)]
pub use planner::{Allocation, BlockReason, DecisionResult, FleetPlan, WorkDecision};
