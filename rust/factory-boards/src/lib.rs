//! Board semantics of `@mastra/factory`: compiled board definitions (`dist/boards/define-board.js`,
//! `buildBoard`) and the flow roles derived from them (`dist/boards/semantics.js`, `boardFlow`).
//!
//! See `rust/MAP.md` § factory-boards for the validations that are not ported.

pub mod board;
pub mod decl;
pub mod event_move;
mod exit_tool;
pub mod flow;
pub mod intake_order;
pub mod intake_routing;
pub mod landing;
mod notices;
pub mod phase;
pub mod registry;
mod rules;
pub mod semantics;
pub mod stored_board;
mod work_seed;

pub use board::{Board, BoardDefinitionError, BoardResult, SourceClosed};
pub use flow::{BoardFlow, PhaseRef, board_flow};
pub use landing::{landing_phase, placement_takes_card, resume_landing_phase};
pub use phase::{Outcome, Phase, PhaseKind};
pub use stored_board::{
    MergedBoard, StoredBoard, StoredPhase, code_behaviour_conflicts, compile_stored_board,
    merge_code_behaviour, stored_board_config,
};
pub use work_seed::work_seed_with_triage;
