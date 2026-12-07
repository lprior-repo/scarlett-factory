//! Port of the transition service's decision rules (`rules/transition-service.js`):
//! the board model they read and the phase roles they derive.

pub mod actor;
pub mod board;
pub mod flow;

pub use actor::{
    AuditActor, TransitionActor, audit_actor_of, is_agent_actor, is_factory_principal_id,
};
pub use board::{Phase, PhaseKind, SourceClosed, TransitionBoard};
pub use flow::{BoardFlow, PhaseRef, board_flow};
