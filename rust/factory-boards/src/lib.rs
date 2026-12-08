//! Board semantics of `@mastra/factory`: compiled board definitions (`dist/boards/define-board.js`,
//! `buildBoard`) and the flow roles derived from them (`dist/boards/semantics.js`, `boardFlow`).
//!
//! See `rust/MAP.md` § factory-boards for the validations that are not ported.

pub mod board;
pub mod decl;
mod exit_tool;
pub mod flow;
mod notices;
pub mod phase;
mod rules;
pub mod semantics;
pub mod stored_board;
mod work_seed;

pub use board::{Board, BoardDefinitionError, BoardResult, SourceClosed};
pub use flow::{BoardFlow, PhaseRef, board_flow};
pub use phase::{Outcome, Phase, PhaseKind};
pub use stored_board::{
    MergedBoard, StoredBoard, StoredPhase, code_behaviour_conflicts, compile_stored_board,
    merge_code_behaviour, stored_board_config,
};
pub use work_seed::work_seed_with_triage;
