//! Shared vocabulary for Scarlett: ids, stations, event kinds and failure classes.

mod bead;
mod codes;
mod event;
mod id;

pub use bead::NewBead;
pub use codes::{
    Direction, Domain, EvidenceLevel, FailureClass, FlowItem, PlanType, Station, Tier,
};
pub use event::{CodeError, Cost, Event, EventKind, NewEvent};
pub use id::{BeadId, IdError, check_id};
