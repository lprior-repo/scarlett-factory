//! Port of the transition service's decision rules (`rules/transition-service.js`):
//! the board model they read and the phase roles they derive.

pub mod actor;
pub mod audit;
pub mod board;
pub mod consent;
pub mod decision;

pub mod decision_validation;
pub mod evaluation;
pub mod flow;
pub mod phase_run;
pub mod pipeline;
pub mod policy;
pub mod pr_rejection;
pub mod rejection;
pub mod request;
pub mod service;
pub mod store;

pub use actor::{
    AuditActor, TransitionActor, audit_actor_of, is_agent_actor, is_factory_principal_id,
};
pub use board::{Phase, PhaseKind, SourceClosed, TransitionBoard};
pub use consent::{
    Autonomy, ConsentEffect, accepts_work, consent_effect, stage_transition_message,
};
pub use decision::{DecisionKind, RunDecision, run_already_underway, starts_run};
pub use flow::{BoardFlow, PhaseRef, board_flow};
pub use rejection::{CurrentPosition, Rejection, is_revision_conflict, rejection, stale_rejection};
pub use request::{Ingress, TransitionRequest, current_stage, reached_target};
