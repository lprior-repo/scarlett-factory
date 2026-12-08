//! Port of the factory board workflow engine: a card's run state, driven by
//! move requests answered by the transition service. Work-item storage, the
//! transition service, board lookup, run storage, and auto-start sit behind
//! the traits in `ports`.

mod board;
mod engine;
mod ports;
pub mod session_hydration;
pub mod source_control;
pub mod start_coordinator;
mod states;
pub mod transition;
pub mod work_items;

pub use board::Board;
pub use engine::Engine;
pub use ports::{
    AutoStart, Boards, MoveRequest, PhaseOutcomes, RunEnd, RunPause, RunStore, Transitions,
    WorkItems,
};
pub use start_coordinator::{
    PrepareInput, PrepareOutput, StartCoordinator, factory_start_transition_error,
    untrusted_shared_session_error, work_item_repository_error,
};
