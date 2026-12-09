//! Port of the factory board workflow engine: a card's run state, driven by
//! move requests answered by the transition service. Work-item storage, the
//! transition service, board lookup, run storage, and auto-start sit behind
//! the traits in `ports`.

mod board;
mod engine;
mod phase_outcome;
mod ports;
pub mod start_coordinator;
mod states;
pub mod terminal_cleanup;
pub mod transition;

pub use board::Board;
pub use engine::Engine;
pub use phase_outcome::PhaseOutcomeAdapter;
pub use ports::{
    AutoStart, Boards, MoveIngress, MoveRequest, PhaseOutcomes, RunEnd, RunPause, RunStore,
    Transitions, WorkItems,
};
pub use start_coordinator::{
    Failure, SourceControlHandle, StartConfig, StartCoordinator, StartPorts, TenantStores,
    call_array,
};
